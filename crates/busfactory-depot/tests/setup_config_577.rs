use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::setup_config::{ConfiguredSetup, SetupSettings};
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::probe::{Daemon, HostReport, HostShell, HostSpec, Runtime, SwarmRole};
use busfactory_mcp::Setup;

const SETTINGS: &str = "address = \"10.0.0.1\"\ncoordinator_image = \"10.0.0.1:5000/busfactory:lab\"\nbuild_root = \"/src/busfactory\"\n";

#[derive(Default)]
struct Recording {
    seen: Mutex<Vec<(String, Option<String>)>>,
}

#[async_trait]
impl HostShell for Recording {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        self.seen
            .lock()
            .unwrap()
            .push((command.to_owned(), host.ssh.clone()));
        Err("no route to host".into())
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        false
    }
}

fn report(name: &str, ssh: &str, arch: Arch, swarm: SwarmRole) -> HostReport {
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
        spec: Some(HostSpec {
            name: name.into(),
            ssh: Some(ssh.into()),
            address: None,
        }),
    }
}

fn reports() -> Vec<HostReport> {
    vec![
        report("higara", "rom@higara", Arch::Amd64, SwarmRole::Manager),
        report("mars", "rom@mars", Arch::Amd64, SwarmRole::Inactive),
        report("mercury", "rom@mercury", Arch::Arm64, SwarmRole::Inactive),
    ]
}

fn configured(
    dir: &tempfile::TempDir,
    shell: Arc<dyn HostShell>,
) -> Result<ConfiguredSetup, String> {
    let path = dir.path().join("depot.toml");
    std::fs::write(&path, "").unwrap();
    ConfiguredSetup::from_files(
        &path,
        DepotConfig::default(),
        shell,
        Arc::new(|_| {
            Err(busfactory_depot_core::error::DepotError::new(
                busfactory_depot_core::error::ErrorCode::Internal,
                "no coordinator in this test",
            ))
        }),
    )
}

#[test]
fn the_settings_need_an_address_an_image_and_a_build_root_and_default_the_rest() {
    let settings = SetupSettings::parse(SETTINGS).unwrap();
    assert_eq!(settings.address, "10.0.0.1");
    assert_eq!(settings.registry_image, "registry:3");
    assert_eq!(settings.scratch, "/srv/depot");
    assert_eq!(settings.helper_image, "alpine:3.20");
    assert!(settings.queue.is_none());
    assert!(SetupSettings::parse("address = \"x\"\n")
        .unwrap_err()
        .contains("coordinator_image"));
}

#[test]
fn a_key_that_is_not_a_setting_is_refused_instead_of_ignored() {
    let why = SetupSettings::parse(&format!("{SETTINGS}adress = \"typo\"\n")).unwrap_err();
    assert!(why.contains("adress"), "{why}");
}

#[test]
fn setup_settings_sit_beside_the_depot_config_and_their_absence_says_where_to_put_them() {
    let dir = tempfile::tempdir().unwrap();
    let why = configured(&dir, Arc::new(Recording::default()))
        .err()
        .unwrap();
    assert!(why.contains("setup.toml"), "{why}");
    assert!(why.contains(&dir.path().display().to_string()), "{why}");
    std::fs::write(dir.path().join("setup.toml"), SETTINGS).unwrap();
    assert!(configured(&dir, Arc::new(Recording::default())).is_ok());
}

#[tokio::test]
async fn plan_names_the_manager_and_touches_no_host() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("setup.toml"), SETTINGS).unwrap();
    let shell = Arc::new(Recording::default());
    let setup = configured(&dir, shell.clone()).unwrap();
    let plan = setup.plan(&reports());
    assert_eq!(plan["ready"], true, "{plan}");
    assert_eq!(plan["manager"], "higara");
    assert!(shell.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn apply_reaches_each_host_by_the_ssh_target_the_caller_gave_and_stops_in_words_when_it_cannot(
) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("setup.toml"), SETTINGS).unwrap();
    let shell = Arc::new(Recording::default());
    let setup = configured(&dir, shell.clone()).unwrap();
    let answer = setup.apply(&reports()).await;
    assert_eq!(answer["applied"], false, "{answer}");
    assert!(
        answer["stopped_at"]
            .as_str()
            .unwrap()
            .starts_with("bootstrap:"),
        "{answer}"
    );
    let seen = shell.seen.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|(_, ssh)| ssh.as_deref() == Some("rom@higara")),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|(_, ssh)| ssh.as_deref() == Some("higara")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn verify_against_a_fleet_that_is_not_there_fails_and_rolls_the_config_back() {
    let dir = tempfile::tempdir().unwrap();
    let own = format!(
        "{SETTINGS}busfactory_config = \"{}\"\n",
        dir.path().join("busfactory.toml").display()
    );
    std::fs::write(dir.path().join("setup.toml"), own).unwrap();
    let setup = configured(&dir, Arc::new(Recording::default())).unwrap();
    let answer = setup.verify().await;
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(answer["rolled_back"], true, "{answer}");
    assert!(
        answer["why"]
            .as_str()
            .unwrap()
            .contains("doctor --depot failed"),
        "{answer}"
    );
}
