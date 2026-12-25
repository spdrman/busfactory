use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::connect::{Check, ClientSetup, Files};
use busfactory_depot::executor::FleetExecutor;
use busfactory_depot::setup::{apply, plan, Executor, PlannedStep};
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::{FleetDefaults, SHIPPED};
use busfactory_depot_core::probe::{Daemon, HostReport, HostShell, HostSpec, Runtime, SwarmRole};

const TOKEN: &str = "SWMTKN-1-0123456789abcdef";

fn report(name: &str, arch: Arch, swarm: SwarmRole) -> HostReport {
    HostReport {
        name: name.into(),
        reachable: true,
        problem: None,
        arch: Some(arch),
        cpus: Some(4),
        memory_bytes: Some(8 << 30),
        docker_version: Some("29.0.2".into()),
        docker_supported: Some(true),
        docker_root_dir: Some("/var/lib/docker".into()),
        daemon: Some(Daemon::Rootful),
        runtime: Some(Runtime::Native),
        swarm: Some(swarm),
        ports: Vec::new(),
        spec: None,
    }
}

fn reports() -> Vec<HostReport> {
    vec![
        report("higara", Arch::Amd64, SwarmRole::Manager),
        report("mars", Arch::Amd64, SwarmRole::Inactive),
        report("mercury", Arch::Arm64, SwarmRole::Inactive),
    ]
}

fn defaults() -> FleetDefaults {
    FleetDefaults::layered(SHIPPED, Some("benchmark_hosts = [\"mercury\"]\n"), None).unwrap()
}

#[derive(Default)]
struct Lab {
    ran: Mutex<Vec<(String, String)>>,
    inputs: Mutex<Vec<(String, String, String)>>,
    joined: Mutex<BTreeSet<String>>,
    fail_on: Mutex<Option<String>>,
    config: Mutex<String>,
    bare_manager: Mutex<bool>,
    proof_state: Mutex<Option<String>>,
}

impl Lab {
    fn on(&self, host: &str) -> Vec<String> {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .filter(|(h, _)| h == host)
            .map(|(_, c)| c.clone())
            .collect()
    }

    fn count(&self, needle: &str) -> usize {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, c)| c.contains(needle))
            .count()
    }
}

#[async_trait]
impl HostShell for Lab {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        self.ran
            .lock()
            .unwrap()
            .push((host.name.clone(), command.to_owned()));
        if self
            .fail_on
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|f| command.contains(f))
        {
            return Err(format!("the daemon refused with token {TOKEN}"));
        }
        if command == "cat /srv/depot/config.toml" {
            return Ok(self.config.lock().unwrap().clone());
        }
        let initialised = !*self.bare_manager.lock().unwrap()
            || self
                .ran
                .lock()
                .unwrap()
                .iter()
                .any(|(_, c)| c.contains("swarm init"));
        let member = (host.name == "higara" && initialised)
            || self.joined.lock().unwrap().contains(&host.name);
        let alias = command
            .split("depot/")
            .nth(1)
            .and_then(|r| r.split(':').next())
            .unwrap_or("")
            .to_owned();
        Ok(
            if command.contains("ControlAvailable") || command.contains("State.Running") {
                "true".into()
            } else if command.contains("LocalNodeState") {
                if member { "active" } else { "inactive" }.into()
            } else if command.contains("docker node ls") {
                let joined = self.joined.lock().unwrap();
                let mut rows = vec!["n0 higara Ready".to_owned()];
                rows.extend(
                    joined
                        .iter()
                        .enumerate()
                        .map(|(i, n)| format!("n{} {n} Ready", i + 1)),
                );
                rows.join("\n")
            } else if command.contains("join-token") {
                TOKEN.into()
            } else if command.contains("docker service ps depot-proof") {
                self.proof_state
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Complete 2 seconds ago ".into())
            } else if command.contains("docker service ps depot-guard") {
                "Running 2 seconds ago".into()
            } else if command.contains("{{.Architecture}}") {
                if alias.ends_with("arm64") {
                    "arm64"
                } else {
                    "amd64"
                }
                .into()
            } else if command.contains("RepoDigests") {
                format!("higara:5000/depot/{alias}@sha256:{}", "ab".repeat(32))
            } else {
                String::new()
            },
        )
    }

    async fn run_with_input(
        &self,
        host: &HostSpec,
        command: &str,
        input: &str,
    ) -> Result<String, String> {
        self.inputs
            .lock()
            .unwrap()
            .push((host.name.clone(), command.to_owned(), input.to_owned()));
        if command.contains("config.toml") {
            *self.config.lock().unwrap() = input.to_owned();
        }
        if command.contains("swarm join") {
            self.joined.lock().unwrap().insert(host.name.clone());
        }
        self.run(host, command).await
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

#[derive(Default)]
struct Healthy(Mutex<usize>);

#[async_trait]
impl Check for Healthy {
    async fn doctor(&self) -> Result<(), String> {
        Ok(())
    }

    async fn buses(&self) -> Result<Vec<(String, Arch)>, String> {
        Ok(vec![
            ("higara".into(), Arch::Amd64),
            ("mars".into(), Arch::Amd64),
            ("mercury".into(), Arch::Arm64),
        ])
    }

    async fn probe(&self, arch: Arch, _key: &str) -> Result<String, String> {
        let mut turn = self.0.lock().unwrap();
        *turn += 1;
        let buses: &[&str] = if arch == Arch::Arm64 {
            &["mercury"]
        } else {
            &["higara", "mars"]
        };
        Ok(buses[*turn % buses.len()].to_owned())
    }
}

struct Rig {
    dir: tempfile::TempDir,
    lab: Arc<Lab>,
    executor: FleetExecutor,
}

fn rig(verify_ref: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let lab = Arc::new(Lab::default());
    let hosts = reports()
        .into_iter()
        .map(|r| {
            (
                HostSpec {
                    name: r.name.clone(),
                    ssh: Some(r.name.clone()),
                    address: None,
                },
                r,
            )
        })
        .collect();
    let executor = FleetExecutor {
        shell: lab.clone(),
        hosts,
        defaults: defaults(),
        fleet: "lab".into(),
        address: "higara".into(),
        public_name: "higara".into(),
        material_dir: dir.path().join("material"),
        scratch: "/srv/depot".into(),
        coordinator_image: "higara:5000/busfactory:lab".into(),
        registry_image: "registry:3".into(),
        registry: "higara:5000".into(),
        verify_ref: verify_ref.map(str::to_owned),
        build_root: "/src/busfactory".into(),
        queue: Some("bench-queue.sh run setup --".into()),
        node_label: "depot.enabled=true".into(),
        helper_image: "alpine:3.20".into(),
        guard_image: None,
        guard_images: Default::default(),
        hook_path: "/home/rom/.busfactory/depot-bench-hook.sh".into(),
        files: Files {
            depot: dir.path().join("client/depot.toml"),
            busfactory: dir.path().join("client/busfactory.toml"),
        },
        client: ClientSetup {
            url: "https://higara:8787".into(),
            token_file: dir.path().join("material/token"),
            ca_file: Some(dir.path().join("material/ca.crt")),
        },
        check: Arc::new(Healthy::default()),
        built: Mutex::default(),
        secrets: Mutex::default(),
    };
    Rig { dir, lab, executor }
}

#[tokio::test]
async fn from_nothing_but_the_host_list_the_whole_plan_runs_each_step_on_its_own_host() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    let state = rig.dir.path().join("setup.json");
    let applied = apply(&plan, &state, &rig.executor).await.unwrap();
    assert_eq!(applied.done.len(), plan.steps.len());
    assert!(applied.skipped.is_empty());

    assert_eq!(rig.lab.count("--name depot-coordinator"), 1);
    assert!(rig
        .lab
        .on("higara")
        .iter()
        .any(|c| c.contains("--name depot-coordinator")));
    assert!(!rig
        .lab
        .on("mars")
        .iter()
        .any(|c| c.contains("--name depot-coordinator")));

    let inputs = rig.lab.inputs.lock().unwrap().clone();
    for host in ["higara", "mars", "mercury"] {
        assert!(
            inputs.iter().any(|(h, c, i)| h == host
                && c.contains("ca.crt")
                && i.contains("BEGIN CERTIFICATE")),
            "{host} was not given the CA"
        );
    }
    assert_eq!(rig.lab.count("swarm join --token"), 2);

    let joined = rig.lab.joined.lock().unwrap().clone();
    assert_eq!(
        joined,
        BTreeSet::from(["mars".to_owned(), "mercury".to_owned()])
    );
    assert_eq!(rig.lab.count("--label-add depot.enabled=true"), 3);
}

#[tokio::test]
async fn a_manager_that_is_not_in_a_swarm_yet_is_initialised_first_and_one_that_is_is_left_alone() {
    let bare = rig(None);
    *bare.lab.bare_manager.lock().unwrap() = true;
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &bare.dir.path().join("setup.json"), &bare.executor)
        .await
        .unwrap();
    assert_eq!(
        bare.lab.count("docker swarm init --advertise-addr higara"),
        1
    );
    let ran = bare.lab.ran.lock().unwrap().clone();
    let init = ran
        .iter()
        .position(|(_, c)| c.contains("swarm init"))
        .unwrap();
    let coordinator = ran
        .iter()
        .position(|(_, c)| c.contains("--name depot-coordinator"))
        .unwrap();
    assert!(init < coordinator);
    assert_eq!(ran[init].0, "higara");

    let existing = rig(None);
    apply(
        &plan,
        &existing.dir.path().join("setup.json"),
        &existing.executor,
    )
    .await
    .unwrap();
    assert_eq!(existing.lab.count("swarm init"), 0);
}

#[tokio::test]
async fn every_image_is_built_where_the_plan_said_and_lands_in_the_coordinator_config_pinned_by_digest(
) {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap();

    let local = rig.lab.on("local");
    assert!(
        local
            .iter()
            .any(|c| c.starts_with("bench-queue.sh run setup -- sh -c")
                && c.contains("ssh://mercury")
                && c.contains("depot/rust-arm64:setup")),
        "{local:?}"
    );
    assert!(local
        .iter()
        .any(|c| c.contains("docker --host ssh://higara build")
            && c.contains("depot/rust-amd64:setup")
            && !c.contains("bench-queue")));
    assert!(!local
        .iter()
        .any(|c| c.contains("ssh://mercury") && c.contains("depot/rust-amd64")));

    let text = rig.lab.config.lock().unwrap().clone();
    let parsed = DepotConfig::parse(&text).unwrap();
    assert_eq!(rig.lab.count("docker restart depot-coordinator"), 0);
    assert_eq!(
        rig.lab.count("docker kill --signal=HUP depot-coordinator"),
        4
    );
    for alias in [
        "rust-amd64",
        "rust-arm64",
        "playwright-amd64",
        "playwright-arm64",
    ] {
        let image = &parsed.images[alias];
        assert!(image.reference.contains("@sha256:"), "{alias}");
    }
    assert_eq!(parsed.images["rust-arm64"].platform.arch, Arch::Arm64);
}

#[tokio::test]
async fn the_benchmark_hook_lands_on_the_benchmark_host_only_and_names_the_manager() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap();
    let hooks: Vec<_> = rig
        .lab
        .inputs
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, c, _)| c.contains("depot-bench-hook.sh"))
        .cloned()
        .collect();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].0, "mercury");
    assert!(hooks[0].2.contains("manager='higara'"));
    assert!(hooks[0].2.contains("docker node inspect mercury"));
}

#[tokio::test]
async fn a_manager_without_an_ssh_target_is_reached_by_its_address_and_without_either_the_hook_step_fails(
) {
    let mut rig = rig(None);
    for (spec, _) in rig
        .executor
        .hosts
        .iter_mut()
        .filter(|(s, _)| s.name == "higara")
    {
        spec.ssh = None;
        spec.address = Some("10.0.0.1".into());
    }
    let plan = plan(&reports(), &defaults()).unwrap();
    let hook = plan
        .steps
        .iter()
        .find(|s| s.id.starts_with("hook:"))
        .unwrap();
    rig.executor.execute(hook).await.unwrap();
    let hooks: Vec<_> = rig
        .lab
        .inputs
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, c, _)| c.contains("depot-bench-hook.sh"))
        .cloned()
        .collect();
    assert!(hooks[0].2.contains("manager='10.0.0.1'"), "{}", hooks[0].2);

    for (spec, _) in rig
        .executor
        .hosts
        .iter_mut()
        .filter(|(s, _)| s.name == "higara")
    {
        spec.address = None;
    }
    let why = rig.executor.execute(hook).await.unwrap_err();
    assert!(
        why.contains("neither an ssh target nor an address"),
        "{why}"
    );
    assert_eq!(
        rig.lab
            .inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, c, _)| c.contains("depot-bench-hook.sh"))
            .count(),
        1
    );
}

#[tokio::test]
async fn the_client_files_are_written_and_the_secrets_are_known_to_the_scrubber() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap();
    let depot = std::fs::read_to_string(&rig.executor.files.depot).unwrap();
    assert!(depot.contains("https://higara:8787"));
    assert!(std::fs::read_to_string(&rig.executor.files.busfactory)
        .unwrap()
        .contains("cargo test*"));
    let secrets = rig.executor.secrets();
    let token = std::fs::read_to_string(rig.dir.path().join("material/token")).unwrap();
    assert!(secrets.iter().any(|s| s == token.trim()));
    assert!(secrets.iter().any(|s| s.contains("PRIVATE KEY")));
}

#[tokio::test]
async fn a_failed_join_stops_there_without_the_join_token_and_a_second_apply_resumes() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    let state = rig.dir.path().join("setup.json");
    *rig.lab.fail_on.lock().unwrap() = Some("docker swarm join".into());
    let stopped = apply(&plan, &state, &rig.executor).await.unwrap_err();
    assert_eq!(stopped.step, "join:mars");
    assert!(!stopped.why.contains(TOKEN), "{}", stopped.why);
    assert!(stopped.done.contains(&"bootstrap:higara".to_owned()));

    *rig.lab.fail_on.lock().unwrap() = None;
    let applied = apply(&plan, &state, &rig.executor).await.unwrap();
    assert!(applied.skipped.contains(&"bootstrap:higara".to_owned()));
    assert_eq!(applied.done.len(), plan.steps.len());
    assert_eq!(rig.lab.count("--name depot-coordinator"), 1);
}

#[tokio::test]
async fn a_proof_passenger_that_failed_stops_setup_at_its_join_with_the_tasks_own_state_and_error() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    *rig.lab.proof_state.lock().unwrap() =
        Some("Failed 2 seconds ago \"task: non-zero exit (7)\"".into());
    let stopped = apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap_err();
    assert_eq!(stopped.step, "join:higara");
    assert!(stopped.why.contains("did not complete"), "{}", stopped.why);
    assert!(stopped.why.contains("non-zero exit (7)"), "{}", stopped.why);
    assert!(rig.lab.count("docker service rm depot-proof-higara") >= 1);
    assert_eq!(rig.lab.count("--label-add"), 0);
}

#[tokio::test]
async fn trust_pulls_the_pinned_image_only_when_one_exists_in_the_registry() {
    let none = rig(None);
    let step = PlannedStep {
        id: "trust:mars".into(),
        host: "higara".into(),
        summary: String::new(),
    };
    none.executor.execute(&step).await.unwrap();
    assert!(!none
        .lab
        .on("mars")
        .iter()
        .any(|c| c.contains("docker pull")));

    let pinned = format!("higara:5000/depot/rust-amd64@sha256:{}", "cd".repeat(32));
    let some = rig(Some(&pinned));
    some.executor.execute(&step).await.unwrap();
    assert!(some
        .lab
        .on("mars")
        .iter()
        .any(|c| c.contains("docker pull") && c.contains(&pinned)));
}

#[tokio::test]
async fn a_step_it_does_not_know_and_a_host_it_was_not_given_are_refused_in_words() {
    let rig = rig(None);
    let unknown = PlannedStep {
        id: "reboot:mars".into(),
        host: "higara".into(),
        summary: String::new(),
    };
    assert!(rig
        .executor
        .execute(&unknown)
        .await
        .unwrap_err()
        .contains("reboot"));
    let stranger = PlannedStep {
        id: "trust:venus".into(),
        host: "venus".into(),
        summary: String::new(),
    };
    assert!(rig
        .executor
        .execute(&stranger)
        .await
        .unwrap_err()
        .contains("venus"));
    assert!(rig.lab.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn each_bus_gets_the_guard_image_of_its_own_architecture_after_the_manager_made_the_guard_material_667(
) {
    let mut rig = rig(None);
    let amd64 = format!("higara:5000/depot-guard@sha256:{}", "a".repeat(64));
    let arm64 = format!("higara:5000/depot-guard@sha256:{}", "b".repeat(64));
    rig.executor.guard_images = [
        ("amd64".to_owned(), amd64.clone()),
        ("arm64".to_owned(), arm64.clone()),
    ]
    .into();
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap();
    let guard_for = |bus: &str| {
        rig.lab
            .on("higara")
            .into_iter()
            .find(|c| c.contains("service create") && c.contains(&format!("depot-guard-{bus}")))
            .unwrap()
    };
    assert!(guard_for("mars").contains(&amd64) && !guard_for("mars").contains(&arm64));
    assert!(guard_for("mercury").contains(&arm64) && !guard_for("mercury").contains(&amd64));
    let ran = rig.lab.ran.lock().unwrap().clone();
    let material = ran
        .iter()
        .position(|(h, c)| h == "higara" && c.contains("docker secret create depot-guard-token"))
        .expect("secret created on the manager");
    let first_guard = ran
        .iter()
        .position(|(_, c)| c.contains("service create") && c.contains("depot-guard-"))
        .unwrap();
    assert!(material < first_guard);
    assert_eq!(
        rig.lab.count("docker secret create depot-guard-token"),
        3,
        "once per join, each guarded by an inspect"
    );
}

#[tokio::test]
async fn without_a_guard_image_setup_makes_no_guard_secret_and_keeps_the_sleeping_guard_667() {
    let rig = rig(None);
    let plan = plan(&reports(), &defaults()).unwrap();
    apply(&plan, &rig.dir.path().join("setup.json"), &rig.executor)
        .await
        .unwrap();
    assert_eq!(rig.lab.count("docker secret"), 0);
    assert!(rig.lab.count("sleep infinity") >= 3);
}
