use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bollard::exec::{CreateExecOptions, StartExecOptions};
use bollard::query_parameters::{
    KillContainerOptionsBuilder, ListContainersOptionsBuilder, ListSecretsOptionsBuilder,
    ListTasksOptions, ListVolumesOptionsBuilder,
};
use bollard::Docker;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_conformance::cases::{job, FLEET};
use busfactory_depot_conformance::chaos::Chaos;
use busfactory_depot_conformance::{run_case, Ending, Failure, Fixture, Staged, IDS};
use busfactory_depot_core::cache::CacheMount;
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, FleetObservation, Launch, Leftover, LogPage, Observation,
    TaskState,
};
use busfactory_depot_core::report::{FinalReport, LogChunk, LogStream};
use busfactory_depot_core::{Arch, BusInfo, Platform};
use serde_json::json;

const FINISH_AFTER_FILE: &str =
    "while [ ! -e /tmp/exit ]; do sleep 0.2; done; exit $(cat /tmp/exit)";
const ENDED: Duration = Duration::from_secs(90);

fn lab_image() -> String {
    std::env::var("DEPOT_LAB_IMAGE").expect(
        "DEPOT_LAB_IMAGE: run tools/depot-lab/test-413.sh with DEPOT_LAB_TEST=conformance_swarm",
    )
}

fn engines() -> HashMap<String, String> {
    std::env::var("DEPOT_LAB_ENGINES")
        .unwrap_or_default()
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(host, address)| (host.to_string(), address.to_string()))
        .collect()
}

fn swarm(fleet: &str) -> SwarmDriver {
    SwarmDriver::new(None, fleet, "depot.enabled=true").with_bus_engines(engines())
}

struct OnTheLab(Arc<SwarmDriver>);

fn onto_the_lab(launch: &Launch) -> Launch {
    let mut real = launch.clone();
    real.image = lab_image();
    real.platform = Platform {
        arch: match std::env::var("DEPOT_LAB_ARCH").as_deref() {
            Ok("arm64") => Arch::Arm64,
            _ => Arch::Amd64,
        },
    };
    real.command = vec!["sh".into(), "-c".into(), FINISH_AFTER_FILE.into()];
    real
}

#[async_trait]
impl Driver for OnTheLab {
    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }

    async fn health(&self) -> Result<String, DriverError> {
        self.0.health().await
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        self.0.buses().await
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        self.0.fleet().await
    }

    async fn launch(&self, launch: &Launch) -> Result<(), DriverError> {
        let mut real = onto_the_lab(launch);
        if self.0.capabilities().volumes {
            real.caches.push(CacheMount {
                volume: format!("depot-work-{}", launch.trip_id),
                target: "/work".into(),
                options: None,
            });
        }
        self.0.launch(&real).await
    }

    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError> {
        self.0.inspect(name).await
    }

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        self.0.list_owned().await
    }

    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError> {
        self.0.output(name, after_seq, max_bytes).await
    }

    async fn tail(&self, name: &str, lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        self.0.tail(name, lines).await
    }

    async fn collect(&self, name: &str) -> Result<Option<FinalReport>, DriverError> {
        self.0.collect(name).await
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        self.0.stop(name).await
    }

    async fn sweep(&self) -> Result<Vec<Leftover>, DriverError> {
        self.0.sweep().await
    }

    async fn reap(&self, leftover: &Leftover) -> Result<(), DriverError> {
        self.0.reap(leftover).await
    }
}

struct SwarmFixture {
    chaos: Mutex<Arc<Chaos>>,
    manager: Docker,
    reports: Mutex<HashMap<String, FinalReport>>,
}

impl SwarmFixture {
    fn new() -> Self {
        let driver: Arc<dyn Driver> = Arc::new(OnTheLab(Arc::new(swarm(FLEET))));
        Self {
            chaos: Mutex::new(Arc::new(Chaos::new(driver))),
            manager: Docker::connect_with_defaults().expect("DOCKER_HOST of the lab manager"),
            reports: Mutex::default(),
        }
    }

    fn raw(&self) -> Arc<Chaos> {
        self.chaos.lock().unwrap().clone()
    }

    async fn holder(&self, name: &str) -> Staged<(Docker, String)> {
        let tasks = self
            .manager
            .list_tasks(None::<ListTasksOptions>)
            .await
            .map_err(|_| "the lab manager did not list tasks")?;
        let nodes = self
            .manager
            .list_nodes(None)
            .await
            .map_err(|_| "the lab manager did not list buses")?;
        let found = tasks
            .into_iter()
            .filter(|t| {
                t.spec
                    .as_ref()
                    .and_then(|s| s.container_spec.as_ref())
                    .and_then(|c| c.labels.as_ref())
                    .and_then(|l| l.get("depot.service"))
                    .is_some_and(|service| service == name)
            })
            .filter_map(|t| {
                let container = t.status?.container_status?.container_id?;
                (!container.is_empty()).then_some((t.node_id?, container))
            })
            .next_back()
            .ok_or("the job has no container yet")?;
        let hostname = nodes
            .into_iter()
            .find(|n| n.id.as_deref() == Some(found.0.as_str()))
            .and_then(|n| n.description?.hostname)
            .ok_or("the bus of the job has no hostname")?;
        let address = engines()
            .get(&hostname)
            .cloned()
            .ok_or("DEPOT_LAB_ENGINES has no address for the bus of the job")?;
        let engine = Docker::connect_with_host(&address).map_err(|_| "no engine address")?;
        Ok((engine, found.1))
    }

    async fn inside(&self, name: &str, script: &str) -> Staged<()> {
        let (engine, container) = self.holder(name).await?;
        let options = CreateExecOptions {
            cmd: Some(vec!["sh".to_string(), "-c".to_string(), script.to_string()]),
            ..Default::default()
        };
        let made = engine
            .create_exec(&container, options)
            .await
            .map_err(|_| "the engine would not exec in the job")?;
        engine
            .start_exec(
                &made.id,
                Some(StartExecOptions {
                    detach: true,
                    ..Default::default()
                }),
            )
            .await
            .map_err(|_| "the engine would not start the exec")?;
        Ok(())
    }

    async fn settled(
        &self,
        name: &str,
        done: impl Fn(&Observation) -> bool,
    ) -> Staged<Observation> {
        let began = Instant::now();
        loop {
            if let Ok(Some(seen)) = self.raw().inspect(name).await {
                if done(&seen) {
                    return Ok(seen);
                }
            }
            if began.elapsed() > ENDED {
                return Err("the job did not reach the state the case waits for");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn clear(&self) {
        let fleet_label = HashMap::from([("label", vec![format!("depot.fleet={FLEET}")])]);
        for address in engines().into_values() {
            let Ok(engine) = Docker::connect_with_host(&address) else {
                continue;
            };
            let listed = engine
                .list_volumes(Some(
                    ListVolumesOptionsBuilder::new()
                        .filters(&fleet_label)
                        .build(),
                ))
                .await;
            for volume in listed
                .map(|l| l.volumes.unwrap_or_default())
                .unwrap_or_default()
            {
                let _ = engine
                    .remove_volume(
                        &volume.name,
                        None::<bollard::query_parameters::RemoveVolumeOptions>,
                    )
                    .await;
            }
        }
        for fleet in [FLEET, "another-fleet"] {
            let driver = swarm(fleet);
            for seen in driver.list_owned().await.unwrap_or_default() {
                for _ in 0..30 {
                    if driver.stop(&seen.name).await.is_ok() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
}

#[async_trait]
impl Fixture for SwarmFixture {
    fn chaos(&self) -> Arc<Chaos> {
        self.raw()
    }

    async fn restricted(&self) -> Staged<Arc<dyn Driver>> {
        let whole = self.raw().capabilities();
        let fewer = Capabilities {
            gpus: false,
            volumes: false,
            secret_files: false,
            own_queue: false,
            ..whole
        };
        Ok(Arc::new(OnTheLab(Arc::new(
            swarm(FLEET).with_capabilities(fewer),
        ))))
    }

    async fn rebuild(&self) -> Staged<()> {
        let driver: Arc<dyn Driver> = Arc::new(OnTheLab(Arc::new(swarm(FLEET))));
        *self.chaos.lock().unwrap() = Arc::new(Chaos::new(driver));
        Ok(())
    }

    async fn second_instance(&self) -> Staged<Arc<dyn Driver>> {
        Ok(Arc::new(OnTheLab(Arc::new(swarm(FLEET)))))
    }

    async fn finish(&self, name: &str, ending: Ending) -> Staged<()> {
        match ending {
            Ending::Exit(code) => {
                self.inside(name, &format!("echo {code} > /tmp/exit"))
                    .await?
            }
            Ending::Signal(signal) => {
                let (engine, container) = self.holder(name).await?;
                engine
                    .kill_container(
                        &container,
                        Some(
                            KillContainerOptionsBuilder::new()
                                .signal(&signal.to_string())
                                .build(),
                        ),
                    )
                    .await
                    .map_err(|_| "the engine would not signal the job")?;
            }
        }
        self.settled(name, |seen| {
            matches!(seen.task, TaskState::Complete | TaskState::Failed)
        })
        .await?;
        Ok(())
    }

    async fn produce(
        &self,
        _name: &str,
        _files: &[(&str, &[u8])],
        _unmatched: &[&str],
    ) -> Staged<()> {
        Err("Delivery::Runner: files and their digests are the runner's work inside the container, the driver never sees them")
    }

    async fn emit(&self, name: &str, lines: &[(LogStream, String)]) -> Staged<()> {
        for batch in lines.chunks(500) {
            let script: String = batch
                .iter()
                .map(|(stream, data)| {
                    let fd = if *stream == LogStream::Stdout { 1 } else { 2 };
                    format!("echo {data} >> /proc/1/fd/{fd};")
                })
                .collect();
            self.inside(name, &script).await?;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        Ok(())
    }

    async fn report(&self, name: &str) -> Staged<Option<FinalReport>> {
        let Ok(Some(seen)) = self.raw().inspect(name).await else {
            return Ok(self.reports.lock().unwrap().get(name).cloned());
        };
        let (Some(code), true) = (
            seen.exit_code,
            matches!(seen.task, TaskState::Complete | TaskState::Failed),
        ) else {
            return Ok(None);
        };
        let signalled = code > 128;
        let report = json!({
            "ticket_id": seen.labels.get("depot.passenger"),
            "trip_id": seen.labels.get("depot.trip"),
            "termination": if signalled { "signalled" } else { "exited" },
            "command_exit_code": (!signalled).then_some(code),
            "signal": signalled.then_some(code - 128),
            "started_at_ms": 0,
            "finished_at_ms": 0,
            "last_log_seq": 0,
            "logs_truncated": false,
            "parcels": [],
            "missing_parcels": [],
        });
        let made: Option<FinalReport> = serde_json::from_value(report).ok();
        if let Some(report) = &made {
            self.reports
                .lock()
                .unwrap()
                .insert(name.to_string(), report.clone());
        }
        Ok(made)
    }

    async fn lose_next_answer(&self) -> Staged<()> {
        self.raw().lose_next_create();
        Ok(())
    }

    async fn side_effects_of(&self, name: &str) -> Staged<usize> {
        let services = self
            .manager
            .list_services(None)
            .await
            .map_err(|_| "the lab manager did not list services")?;
        Ok(services
            .iter()
            .filter(|s| s.spec.as_ref().and_then(|s| s.name.as_deref()) == Some(name))
            .count())
    }

    async fn plant_foreign(&self) -> Staged<String> {
        let mut foreign = job();
        foreign.fleet = "another-fleet".into();
        swarm("another-fleet")
            .launch(&onto_the_lab(&foreign))
            .await
            .map_err(|_| "the other fleet's job was not planted")?;
        Ok(foreign.name())
    }

    async fn survives(&self, name: &str) -> Staged<bool> {
        Ok(self.side_effects_of(name).await? > 0)
    }

    async fn is_running(&self, name: &str) -> Staged<bool> {
        Ok(matches!(
            self.raw().inspect(name).await,
            Ok(Some(seen)) if seen.task == TaskState::Running
        ))
    }

    async fn wedge_stop(&self, name: &str, wedged: bool) -> Staged<()> {
        let (engine, container) = self.holder(name).await?;
        if wedged {
            engine
                .pause_container(&container)
                .await
                .map_err(|_| "the engine would not pause the job")?;
        } else {
            engine
                .unpause_container(&container)
                .await
                .map_err(|_| "the engine would not unpause the job")?;
        }
        Ok(())
    }

    async fn pass_time(&self, _ms: u64) -> Staged<()> {
        Err("a real engine's clock cannot be moved, and under Delivery::Runner the scheduler's clock owns timed_out")
    }

    async fn lose_bus(&self, _bus: &str, _lost: bool) -> Staged<()> {
        Err("the lab can only pause bus b from outside through the DEPOT-PAUSE-B line, and a case cannot pin its job there")
    }

    async fn residue(&self) -> Staged<Vec<String>> {
        let mut left = Vec::new();
        let fleet_label = HashMap::from([("label", vec![format!("depot.fleet={FLEET}")])]);
        let secrets = self
            .manager
            .list_secrets(Some(
                ListSecretsOptionsBuilder::new()
                    .filters(&fleet_label)
                    .build(),
            ))
            .await
            .map_err(|_| "the lab manager did not list secrets")?;
        left.extend(
            secrets
                .into_iter()
                .filter_map(|s| Some(format!("secret:{}", s.spec?.name?))),
        );
        for (host, address) in engines() {
            let engine = Docker::connect_with_host(&address).map_err(|_| "no engine address")?;
            let containers = engine
                .list_containers(Some(
                    ListContainersOptionsBuilder::new()
                        .all(true)
                        .filters(&fleet_label)
                        .build(),
                ))
                .await
                .map_err(|_| "an engine did not list containers")?;
            left.extend(
                containers
                    .into_iter()
                    .filter_map(|c| Some(format!("container:{host}:{}", c.id?))),
            );
            let volumes = engine
                .list_volumes(Some(
                    ListVolumesOptionsBuilder::new()
                        .filters(&fleet_label)
                        .build(),
                ))
                .await
                .map_err(|_| "an engine did not list volumes")?;
            left.extend(volumes.volumes.unwrap_or_default().into_iter().map(|v| {
                if v.labels.contains_key("depot.cache") {
                    format!("cache:{}", v.name)
                } else {
                    format!("volume:{host}:{}", v.name)
                }
            }));
        }
        left.sort();
        Ok(left)
    }

    async fn records(&self) -> Staged<String> {
        Ok(String::new())
    }

    async fn fill_spool(&self, _full: bool) -> Staged<()> {
        Err("the spool is the coordinator's, a driver has none under Delivery::Runner")
    }
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn every_case_of_the_suite_passes_or_is_skipped_by_name_923() {
    let mut broke = Vec::new();
    for id in IDS {
        let fixture = SwarmFixture::new();
        fixture.clear().await;
        let verdict = run_case(id, &fixture).await;
        fixture.clear().await;
        match verdict {
            Ok(()) => println!("{id} passed"),
            Err(Failure::Skipped(why)) => println!("{id} skipped: {why}"),
            Err(Failure::Broke(what)) => {
                println!("{id} BROKE: {what}");
                broke.push(format!("{id}: {what}"));
            }
        }
    }
    assert!(broke.is_empty(), "{broke:#?}");
}
