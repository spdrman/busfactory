use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_depot::auth::Tokens;
use busfactory_depot::client::{coordinator_url, HttpClient};
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::reload::ReloadingClient;
use busfactory_depot::server;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::bus::availability_reason;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{Arch, Availability, BusInfo, ErrorCode, Platform, ResourceRequest};

const ALICE: &str = "alice-token-0123456789";

struct Fleet {
    address: std::net::SocketAddr,
}

async fn fleet(dir: &Path, bus: &str) -> Fleet {
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        bus,
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.join(format!("state-{bus}"));
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let path = dir.join(format!("tokens-{bus}.json"));
    std::fs::write(
        &path,
        format!(r#"{{"tokens":[{{"principal":"alice","token":"{ALICE}"}}]}}"#),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(server::serve(
        coordinator,
        tokens,
        listener,
        std::future::pending(),
    ));
    Fleet { address }
}

fn write_config(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    let bumped = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(bumped).unwrap();
}

fn token_file(dir: &Path, name: &str, token: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, token).unwrap();
    path
}

#[test]
fn a_missing_token_file_names_the_config_file_and_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("depot.toml");
    std::fs::write(&config, "[client]\nurl = \"http://127.0.0.1:1\"\n").unwrap();
    let loaded = DepotConfig::load(Some(&config)).unwrap();
    let message = HttpClient::connect(&loaded).err().unwrap().message;
    assert!(message.contains("client.token_file"), "{message}");
    assert!(message.contains(config.to_str().unwrap()), "{message}");

    let message = HttpClient::connect(&DepotConfig::default())
        .err()
        .unwrap()
        .message;
    assert!(message.contains("no depot config file"), "{message}");
    assert!(message.contains("DEPOT_CONFIG"), "{message}");
}

#[tokio::test]
async fn a_session_picks_up_a_fixed_config_and_a_rotated_token_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = fleet(dir.path(), "w1").await;
    let config = dir.path().join("depot.toml");
    let url = format!("http://127.0.0.1:{}", fleet.address.port());
    write_config(&config, &format!("[client]\nurl = \"{url}\"\n"));
    let client = ReloadingClient::new(Some(&config), None);

    let broken = client.buses().await.unwrap_err();
    assert!(
        broken.message.contains("client.token_file"),
        "{}",
        broken.message
    );
    assert!(
        broken.message.contains(config.to_str().unwrap()),
        "{}",
        broken.message
    );

    let good = token_file(dir.path(), "good.token", ALICE);
    write_config(
        &config,
        &format!("[client]\nurl = \"{url}\"\ntoken_file = {good:?}\n"),
    );
    assert_eq!(client.buses().await.unwrap().buses[0].id, "w1");

    let stale = token_file(dir.path(), "stale.token", "not-a-token-0123456789");
    write_config(
        &config,
        &format!("[client]\nurl = \"{url}\"\ntoken_file = {stale:?}\n"),
    );
    assert_eq!(
        client.buses().await.unwrap_err().code,
        ErrorCode::Unauthenticated
    );
    write_config(
        &config,
        &format!("[client]\nurl = \"{url}\"\ntoken_file = {good:?}\n"),
    );
    assert!(client.queue().await.is_ok());
}

#[tokio::test]
async fn a_token_file_written_after_the_config_is_picked_up_too() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = fleet(dir.path(), "w1").await;
    let config = dir.path().join("depot.toml");
    let url = format!("http://127.0.0.1:{}", fleet.address.port());
    let late = dir.path().join("late.token");
    write_config(
        &config,
        &format!("[client]\nurl = \"{url}\"\ntoken_file = {late:?}\n"),
    );
    let client = ReloadingClient::new(Some(&config), None);
    assert!(client.buses().await.is_err());
    std::fs::write(&late, ALICE).unwrap();
    assert_eq!(client.buses().await.unwrap().buses[0].id, "w1");
}

#[tokio::test]
async fn several_coordinators_are_chosen_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let home = fleet(dir.path(), "home-bus").await;
    let lab = fleet(dir.path(), "lab-bus").await;
    let token = token_file(dir.path(), "alice.token", ALICE);
    let config = dir.path().join("depot.toml");
    write_config(
        &config,
        &format!(
            "[client]\nurl = \"http://127.0.0.1:{}\"\ntoken_file = {token:?}\n[coordinators.lab]\nurl = \"http://127.0.0.1:{}\"\ntoken_file = {token:?}\n",
            home.address.port(),
            lab.address.port()
        ),
    );
    let default = ReloadingClient::new(Some(&config), None);
    let named = ReloadingClient::new(Some(&config), Some("lab"));
    assert_eq!(default.buses().await.unwrap().buses[0].id, "home-bus");
    assert_eq!(named.buses().await.unwrap().buses[0].id, "lab-bus");

    let missing = ReloadingClient::new(Some(&config), Some("nas"));
    let error = missing.buses().await.unwrap_err();
    assert!(error.message.contains("\"nas\""), "{}", error.message);
    assert!(error.message.contains("lab"), "{}", error.message);
}

fn bus(id: &str, hostname: &str, arch: Arch) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: hostname.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 << 30,
        },
        reserved: Some(ResourceRequest::default()),
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        load: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
    }
}

#[test]
fn buses_are_named_for_the_host_with_the_hostname_and_arch_beside_it() {
    let mut vm = bus("n1", "colima", Arch::Arm64);
    vm.host = Some("mercury".into());
    let mut paused = bus("n2", "docker-desktop", Arch::Amd64);
    paused.host = Some("macbook".into());
    paused.availability = Availability::Draining;
    paused.availability_reason = Some("paused for the benchmark run".into());
    let plain = bus("n3", "nas-01", Arch::Amd64);
    assert_eq!(vm.display_name(), "mercury");
    assert_eq!(plain.display_name(), "nas-01");

    let lines = bus_lines(&BusesResponse {
        buses: vec![vm, paused, plain],
        observed_at_ms: 0,
        backend_healthy: true,
        backend_error: None,
        ..BusesResponse::default()
    });
    let header = &lines[0];
    for column in ["NAME", "HOSTNAME", "ARCH", "STATE"] {
        assert!(header.contains(column), "{header}");
    }
    let row = |name: &str| lines.iter().find(|l| l.starts_with(name)).unwrap().clone();
    let mercury = row("mercury");
    assert!(
        mercury.contains("colima") && mercury.contains("arm64"),
        "{mercury}"
    );
    let macbook = row("macbook");
    assert!(
        macbook.contains("docker-desktop") && macbook.contains("amd64"),
        "{macbook}"
    );
    assert!(
        macbook.contains("draining") && macbook.contains("paused for the benchmark run"),
        "{macbook}"
    );
    let nas = row("nas-01");
    assert!(nas.contains("ready"), "{nas}");
}

#[test]
fn the_reason_comes_from_the_label_or_from_the_engines_setting() {
    let none = std::collections::HashMap::new();
    let labelled = std::collections::HashMap::from([(
        "depot.reason".to_string(),
        "benchmark in progress".to_string(),
    )]);
    assert_eq!(
        availability_reason(Some("pause"), &labelled).as_deref(),
        Some("benchmark in progress")
    );
    assert_eq!(
        availability_reason(Some("pause"), &none).as_deref(),
        Some("paused")
    );
    assert_eq!(
        availability_reason(Some("drain"), &none).as_deref(),
        Some("drained")
    );
    assert_eq!(availability_reason(Some("active"), &labelled), None);
    assert_eq!(availability_reason(None, &none), None);
}

#[test]
fn a_named_coordinator_beats_the_environment_and_the_environment_beats_the_client_table() {
    let mut config = DepotConfig::default();
    config.client.url = "https://from-client:8787".into();
    config.coordinators.insert("lab".into(), {
        let mut lab = config.client.clone();
        lab.url = "https://from-lab:8787".into();
        lab
    });
    let env = Some("https://from-env:8787");
    assert_eq!(coordinator_url(&config, env).0, "https://from-env:8787");
    assert_eq!(coordinator_url(&config, None).0, "https://from-client:8787");
    let named = config.select("lab").unwrap();
    assert_eq!(coordinator_url(&named, env).0, "https://from-lab:8787");
}

#[test]
fn buses_shows_the_measured_pressure_next_to_the_seat_reservations_667() {
    let mut busy = bus("n1", "higara", Arch::Amd64);
    busy.load = Some(busfactory_depot_core::bus::BusLoad {
        cpu_pct: 12,
        io_pct: 55,
        memory_pct: 3,
        load1_x100: 120,
        cpu_busy_pct: None,
    });
    let silent = bus("n2", "mars", Arch::Amd64);
    let lines = bus_lines(&BusesResponse {
        buses: vec![busy, silent],
        ..BusesResponse::default()
    });
    let row = |name: &str| lines.iter().find(|l| l.starts_with(name)).unwrap().clone();
    assert!(
        row("higara").contains("measured cpu pressure 12% io 55% mem 3% load 1.20"),
        "{}",
        row("higara")
    );
    assert!(!row("mars").contains("measured"), "{}", row("mars"));
}
