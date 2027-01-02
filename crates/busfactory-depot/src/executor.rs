use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot_core::bus::{Arch, Availability, Platform};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::FleetDefaults;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec};
use busfactory_depot_core::request::PassengerRequest;
use busfactory_depot_core::resources::ResourceRequest;
use busfactory_depot_core::DepotError;

use crate::bench::hook_script;
use crate::bootstrap::{self, Bootstrap, Material, StepFailure};
use crate::connect::{self, Check, ClientSetup, Files};
use crate::images::{build_and_push, with_images, BuildRequest, BuildTarget, Built};
use crate::join::{join, JoinSpec};
use crate::setup::{Executor, PlannedStep};
use crate::trust::{self, Bus, Trust};

pub struct FleetExecutor {
    pub shell: Arc<dyn HostShell>,
    pub hosts: Vec<(HostSpec, HostReport)>,
    pub defaults: FleetDefaults,
    pub fleet: String,
    pub address: String,
    pub public_name: String,
    pub material_dir: PathBuf,
    pub scratch: String,
    pub coordinator_image: String,
    pub registry_image: String,
    pub registry: String,
    pub verify_ref: Option<String>,
    pub build_root: String,
    pub queue: Option<String>,
    pub node_label: String,
    pub helper_image: String,
    pub guard_image: Option<String>,
    pub guard_images: std::collections::BTreeMap<String, String>,
    pub hook_path: String,
    pub files: Files,
    pub client: ClientSetup,
    pub check: Arc<dyn Check>,
    pub built: Mutex<Vec<Built>>,
    pub secrets: Mutex<Vec<String>>,
}

fn plain_path<'a>(what: &str, path: &'a str) -> Result<&'a str, String> {
    if path.is_empty()
        || !path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    {
        return Err(format!(
            "{what} {path:.60} may only hold letters, digits and _ . / -"
        ));
    }
    Ok(path)
}

fn said(failure: StepFailure) -> String {
    format!(
        "{} failed after {}: {}",
        failure.step,
        failure.done.join(", "),
        failure.why
    )
}

impl FleetExecutor {
    fn host(&self, name: &str) -> Result<&(HostSpec, HostReport), String> {
        self.hosts
            .iter()
            .find(|(spec, _)| spec.name == name)
            .ok_or_else(|| format!("{name} is not one of the hosts"))
    }

    fn remember(&self, secrets: impl IntoIterator<Item = String>) {
        self.secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(secrets);
    }

    fn material(&self) -> Result<Material, String> {
        Material::ensure(&self.material_dir, &self.public_name, &self.address)
            .map_err(|e| e.message)
    }

    async fn bootstrap(&self, manager: &HostSpec) -> Result<(), String> {
        let state = self
            .shell
            .run(manager, "docker info --format '{{.Swarm.LocalNodeState}}'")
            .await?;
        if state.trim() == "inactive" {
            let address = plain_path("address", &self.address)?;
            self.shell
                .run(
                    manager,
                    &format!("docker swarm init --advertise-addr {address}"),
                )
                .await?;
        }
        let material = self.material()?;
        self.remember([material.server_key.0.clone(), material.token.0.clone()]);
        let plan = bootstrap::plan(
            &Bootstrap {
                manager: manager.clone(),
                name: self.public_name.clone(),
                address: self.address.clone(),
                scratch: self.scratch.clone(),
                fleet: self.fleet.clone(),
                coordinator_image: self.coordinator_image.clone(),
                registry_image: self.registry_image.clone(),
            },
            &material,
        );
        bootstrap::apply(self.shell.as_ref(), manager, &plan)
            .await
            .map(drop)
            .map_err(said)
    }

    async fn trust(&self, spec: &HostSpec, report: &HostReport) -> Result<(), String> {
        let material = self.material()?;
        let (Some(daemon), Some(runtime)) = (report.daemon, report.runtime) else {
            return Err(format!(
                "{} did not say which daemon and runtime it runs",
                spec.name
            ));
        };
        let mut steps = trust::plan(
            &Trust {
                registry: self.registry.clone(),
                ca_pem: material.ca_cert,
                verify_ref: self
                    .verify_ref
                    .clone()
                    .unwrap_or_else(|| format!("{}/none@sha256:{}", self.registry, "0".repeat(64))),
            },
            &Bus {
                host: spec.clone(),
                daemon,
                runtime,
            },
        )
        .map_err(|e| e.message)?;
        if self.verify_ref.is_none() {
            steps.retain(|s| s.name != "pull");
        }
        bootstrap::apply(self.shell.as_ref(), spec, &steps)
            .await
            .map(drop)
            .map_err(said)
    }

    async fn join(&self, manager: &HostSpec, bus: &HostSpec) -> Result<(), String> {
        let arch = self.host(&bus.name)?.1.arch;
        let guard_image =
            crate::guard::image_for(arch, &self.guard_images, self.guard_image.as_deref());
        if guard_image.is_some() {
            crate::join::plain("public name", &self.public_name, "")
                .map_err(|e| format!("guard material: {e}"))?;
            let command = crate::guard::material_command(
                plain_path("scratch", &self.scratch)?,
                &self.public_name,
            );
            self.shell.run(manager, &command).await.map_err(|e| {
                format!(
                    "the guard secret and configs could not be made on {}: {e}",
                    manager.name
                )
            })?;
        }
        join(
            self.shell.as_ref(),
            &JoinSpec {
                manager: manager.clone(),
                manager_address: self.address.clone(),
                bus: bus.clone(),
                hostname: bus.name.clone(),
                reserve: self.defaults.reserve_for(&bus.name).clone(),
                label: self.node_label.clone(),
                helper_image: self.helper_image.clone(),
                guard_image,
                wait_tries: 30,
                wait_delay_ms: 2000,
            },
        )
        .await
        .map(drop)
        .map_err(said)
    }

    async fn image(
        &self,
        alias: &str,
        builder: &HostSpec,
        manager: &HostSpec,
    ) -> Result<(), String> {
        let image = self
            .defaults
            .images
            .get(alias)
            .ok_or_else(|| format!("no image alias {alias}"))?;
        let scratch = plain_path("scratch", &self.scratch)?;
        let built = build_and_push(
            self.shell.as_ref(),
            &BuildRequest {
                root: self.build_root.clone(),
                registry: self.registry.clone(),
                queue: self.queue.clone(),
            },
            &BuildTarget {
                alias: alias.to_owned(),
                arch: image.arch,
                dockerfile: image.dockerfile.clone(),
                repository: format!("depot/{alias}"),
                tag: "setup".into(),
                base: None,
                builder: builder.clone(),
                benchmark_host: self.defaults.benchmark_hosts.contains(&builder.name),
            },
        )
        .await
        .map_err(said)?;
        let all = {
            let mut list = self.built.lock().unwrap_or_else(|e| e.into_inner());
            list.retain(|b| b.alias != built.alias);
            list.push(built);
            list.clone()
        };
        let file = format!("{scratch}/config.toml");
        let text = self.shell.run(manager, &format!("cat {file}")).await?;
        let next = with_images(&text, &all).map_err(|e| e.message)?;
        self.shell
            .run_with_input(manager, &format!("sh -c 'umask 077; cat > {file}'"), &next)
            .await?;
        self.shell
            .run(manager, "docker kill --signal=HUP depot-coordinator")
            .await
            .map(drop)
    }

    async fn hook(&self, manager: &HostSpec, bus: &HostSpec) -> Result<(), String> {
        let reach = manager.ssh.as_deref().or(manager.address.as_deref()).ok_or_else(|| {
            format!("{} has neither an ssh target nor an address, so the benchmark hook on {} could not reach it", manager.name, bus.name)
        })?;
        let script = hook_script(reach, &bus.name)?;
        let path = plain_path("hook path", &self.hook_path)?;
        let command = format!(
            "sh -c 'umask 077; mkdir -p \"$(dirname {path})\" && cat > {path} && chmod 700 {path}'"
        );
        self.shell
            .run_with_input(bus, &command, &script)
            .await
            .map(drop)
    }
}

#[async_trait]
impl Executor for FleetExecutor {
    async fn execute(&self, step: &PlannedStep) -> Result<(), String> {
        let (kind, name) = step
            .id
            .split_once(':')
            .ok_or_else(|| format!("step {} has no kind", step.id))?;
        let manager = &self.host(&step.host)?.0;
        match kind {
            "bootstrap" => self.bootstrap(manager).await,
            "trust" => {
                let (spec, report) = self.host(name)?;
                self.trust(spec, report).await
            }
            "join" => {
                let (spec, _) = self.host(name)?;
                let (manager, _) = self.host(&self.manager_name()?)?;
                self.join(manager, spec).await
            }
            "image" => {
                let (primary, _) = self.host(&self.manager_name()?)?;
                self.image(name, manager, primary).await
            }
            "hook" => {
                let (manager, _) = self.host(&self.manager_name()?)?;
                self.hook(manager, &self.host(name)?.0.clone()).await
            }
            "connect" => connect::apply(
                &self.files,
                &self.defaults,
                &self.client,
                self.check.as_ref(),
            )
            .await
            .map(drop)
            .map_err(|f| f.why),
            other => Err(format!("do not know how to run a {other} step")),
        }
    }

    fn secrets(&self) -> Vec<String> {
        self.secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl FleetExecutor {
    fn manager_name(&self) -> Result<String, String> {
        self.hosts
            .iter()
            .find(|(_, r)| r.swarm == Some(busfactory_depot_core::probe::SwarmRole::Manager))
            .or_else(|| self.hosts.first())
            .map(|(s, _)| s.name.clone())
            .ok_or_else(|| "no hosts".to_owned())
    }
}

type Connect = Box<dyn Fn(&DepotConfig) -> Result<Arc<dyn DepotClient>, DepotError> + Send + Sync>;

pub struct ClientCheck {
    pub config: PathBuf,
    pub images: std::collections::BTreeMap<String, busfactory_depot_core::defaults::ImageAlias>,
    pub connect: Connect,
}

impl ClientCheck {
    fn client(&self) -> Result<(DepotConfig, Arc<dyn DepotClient>), String> {
        let config = DepotConfig::load(Some(&self.config)).map_err(|e| e.message)?;
        let client = (self.connect)(&config).map_err(|e| e.message)?;
        Ok((config, client))
    }
}

fn throw_away(
    alias: &str,
    arch: Arch,
    key: &str,
    argv: &[&str],
    nano_cpus: u64,
) -> PassengerRequest {
    PassengerRequest {
        estimate_seconds: None,
        alternatives: Vec::new(),
        argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        cwd: ".".into(),
        image: alias.to_owned(),
        resources: ResourceRequest {
            nano_cpus,
            memory_bytes: 128 << 20,
        },
        platform: Platform { arch },
        queue_timeout_seconds: Some(300),
        execution_timeout_seconds: 120,
        pids_limit: 256,
        env: Default::default(),
        parcels: Vec::new(),
        idempotency_key: key.to_owned(),
        luggage: None,
        profile: None,
        project: Some("setup".into()),
        driver: None,
        priority: Default::default(),
        extra_luggage: Default::default(),
        disk_bytes: None,
        requires: Vec::new(),
        gpus: 0,
        retries: 0,
        retry_on_timeout: false,
        cache_key: None,
        pr: None,
        repo: None,
        cache_reset: false,
        reserve_memory_bytes: None,
        class: None,
        submitter: None,
        queue: None,
        group: None,
    }
}

async fn settled(
    client: &dyn DepotClient,
    passenger: busfactory_depot_core::TicketId,
) -> Result<busfactory_depot_core::PassengerStatus, String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(360);
    loop {
        let waited = client
            .wait(passenger, 30_000)
            .await
            .map_err(|e| e.message)?;
        if waited.terminal || std::time::Instant::now() >= deadline {
            return Ok(waited.passenger);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[async_trait]
impl Check for ClientCheck {
    async fn doctor(&self) -> Result<(), String> {
        let config = DepotConfig::load(Some(&self.config)).map_err(|e| e.message)?;
        crate::doctor::passes(&config).await
    }

    async fn buses(&self) -> Result<Vec<(String, Arch)>, String> {
        let (_, client) = self.client()?;
        let answer = client.buses().await.map_err(|e| e.message)?;
        Ok(answer
            .buses
            .into_iter()
            .filter(|w| w.eligible && w.availability == Availability::Ready)
            .map(|w| (w.hostname, w.platform.arch))
            .collect())
    }

    async fn probe(&self, arch: Arch, key: &str) -> Result<String, String> {
        let (_, client) = self.client()?;
        let (alias, _) = self
            .images
            .iter()
            .find(|(_, image)| image.arch == arch)
            .ok_or_else(|| format!("no approved image for {}", arch.as_str()))?;
        let request = throw_away(alias, arch, key, &["uname", "-m"], 500_000_000);
        let sent = client.submit(&request).await.map_err(|e| e.message)?;
        let passenger = settled(client.as_ref(), sent.ticket_id).await?;
        if passenger.state != busfactory_depot_core::state::PassengerState::Succeeded {
            return Err(format!(
                "passenger {} ended {}",
                sent.ticket_id,
                passenger.state.as_str()
            ));
        }
        let bus = passenger.trip.bus_id.clone().unwrap_or_default();
        let known = client.buses().await.map_err(|e| e.message)?;
        known
            .buses
            .into_iter()
            .find(|w| w.id == bus)
            .map(|w| w.hostname)
            .ok_or_else(|| {
                format!(
                    "passenger {} ran on a bus the fleet no longer lists",
                    sent.ticket_id
                )
            })
    }

    async fn spread(
        &self,
        arch: Arch,
        buses: &[String],
        key: &str,
    ) -> (std::collections::BTreeSet<String>, String) {
        let outcome: Result<std::collections::BTreeSet<String>, String> = async {
            let (_, client) = self.client()?;
            let (alias, _) = self
                .images
                .iter()
                .find(|(_, image)| image.arch == arch)
                .ok_or_else(|| format!("no approved image for {}", arch.as_str()))?;
            let listed = client.buses().await.map_err(|e| e.message)?.buses;
            let here: Vec<_> = listed
                .iter()
                .filter(|w| {
                    w.eligible
                        && w.availability == Availability::Ready
                        && w.platform.arch == arch
                        && buses.contains(&w.hostname)
                })
                .collect();
            let free = |w: &busfactory_depot_core::BusInfo| {
                w.total
                    .nano_cpus
                    .saturating_sub(w.reserved.map_or(0, |r| r.nano_cpus))
            };
            let size = here
                .iter()
                .map(|w| free(w))
                .min()
                .unwrap_or(0)
                .min(1_000_000_000);
            if size < 100_000_000 {
                return Err(
                    "a bus has less than 0.1 CPU free, so no passenger fits beside the guard"
                        .into(),
                );
            }
            let slots: u64 = here.iter().map(|w| free(w) / size).sum();
            let mut sent = Vec::new();
            for i in 0..slots {
                let request =
                    throw_away(alias, arch, &format!("{key}-{i}"), &["sleep", "15"], size);
                sent.push(
                    client
                        .submit(&request)
                        .await
                        .map_err(|e| e.message)?
                        .ticket_id,
                );
            }
            let mut seen = std::collections::BTreeSet::new();
            for id in sent {
                let passenger = settled(client.as_ref(), id).await?;
                if passenger.state != busfactory_depot_core::state::PassengerState::Succeeded {
                    return Err(format!("passenger {id} ended {}", passenger.state.as_str()));
                }
                let bus = passenger.trip.bus_id.clone().unwrap_or_default();
                if let Some(w) = listed.iter().find(|w| w.id == bus) {
                    seen.insert(w.hostname.clone());
                }
            }
            Ok(seen)
        }
        .await;
        match outcome {
            Ok(seen) => (seen, String::new()),
            Err(why) => (std::collections::BTreeSet::new(), why),
        }
    }
}
