use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, PassengerState, Platform, ResourceRequest,
    TicketId,
};
use clap::Parser;

const GIB: u64 = 1 << 30;

const PROFILES: &str = r#"
[profiles.portable]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
platform = "any"

[profiles.portable-gpu]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
platform = "any"
gpus = 1

[profiles.portable-lonely]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "lonely"
platform = "any"

[profiles.pin-amd]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
platform = "amd64"

[profiles.plain]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
"#;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn config() -> DepotConfig {
    let mut config = DepotConfig::parse(PROFILES).unwrap();
    for (alias, arch) in [
        ("rust", Arch::Amd64),
        ("rust-arm64", Arch::Arm64),
        ("lonely", Arch::Amd64),
    ] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    config
}

fn spec(profile: &str) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        profile: Some(profile.into()),
        idempotency_key: Some(format!("key-{profile}")),
        ..PassengerSpec::default()
    }
}

fn alternatives(request: &PassengerRequest) -> Vec<(String, Arch)> {
    request
        .alternatives
        .iter()
        .map(|a| (a.image.clone(), a.platform.arch))
        .collect()
}

#[test]
fn a_profile_that_says_any_makes_a_passenger_that_carries_both_images_747() {
    let request = config().request(spec("portable")).unwrap();
    assert_eq!(
        alternatives(&request),
        [
            ("rust".to_string(), Arch::Amd64),
            ("rust-arm64".to_string(), Arch::Arm64)
        ]
    );
    assert_eq!(request.image, "rust");
    assert_eq!(request.platform.arch, Arch::Amd64);
}

#[test]
fn a_profile_without_the_setting_is_portable_when_its_image_has_a_pair_805() {
    let request = config().request(spec("plain")).unwrap();
    assert_eq!(request.alternatives.len(), 2);
    assert_eq!(request.platform.arch, Arch::Amd64);
    let starter = DepotConfig::default().request(PassengerSpec {
        image: Some("rust".into()),
        ..spec("unit-test")
    });
    assert!(starter.is_ok_and(|r| r.alternatives.is_empty()));
}

#[test]
fn an_explicit_platform_pins_a_passenger_whose_profile_says_any_747() {
    for arch in [Arch::Amd64, Arch::Arm64] {
        let request = config()
            .request(PassengerSpec {
                platform: Some(Platform { arch }),
                ..spec("portable")
            })
            .unwrap();
        assert!(request.alternatives.is_empty(), "{arch:?}");
        assert_eq!(request.platform.arch, arch);
    }
}

#[test]
fn gpus_pin_a_passenger_whose_profile_says_any_747() {
    let by_flag = config()
        .request(PassengerSpec {
            gpus: 1,
            ..spec("portable")
        })
        .unwrap();
    assert!(by_flag.alternatives.is_empty());
    let by_profile = config().request(spec("portable-gpu")).unwrap();
    assert!(by_profile.alternatives.is_empty());
    assert_eq!(by_profile.gpus, 1);
}

#[test]
fn an_image_without_a_pair_pins_a_passenger_whose_profile_says_any_747() {
    let by_profile = config().request(spec("portable-lonely")).unwrap();
    assert!(by_profile.alternatives.is_empty());
    assert_eq!(by_profile.image, "lonely");
    let by_flag = config()
        .request(PassengerSpec {
            image: Some("lonely".into()),
            ..spec("portable")
        })
        .unwrap();
    assert!(by_flag.alternatives.is_empty());
    assert_eq!(by_flag.image, "lonely");
}

#[test]
fn an_explicit_image_that_has_a_pair_stays_portable_747() {
    let request = config()
        .request(PassengerSpec {
            image: Some("rust".into()),
            ..spec("portable")
        })
        .unwrap();
    assert_eq!(request.alternatives.len(), 2);
}

#[test]
fn a_profile_that_says_amd64_pins_the_passenger_and_a_flag_beats_it_747() {
    let pinned = config().request(spec("pin-amd")).unwrap();
    assert!(pinned.alternatives.is_empty());
    assert_eq!(pinned.platform.arch, Arch::Amd64);
    let mut config = config();
    config.profiles.get_mut("pin-amd").unwrap().image = Some("rust-arm64".into());
    let refused = config.admit(&config.request(spec("pin-amd")).unwrap());
    assert!(refused.is_err_and(|e| e.to_string().contains("--platform")));
    let flagged = config
        .request(PassengerSpec {
            platform: Some(Platform { arch: Arch::Arm64 }),
            ..spec("pin-amd")
        })
        .unwrap();
    assert_eq!(flagged.platform.arch, Arch::Arm64);
    assert!(config.admit(&flagged).is_ok());
}

#[test]
fn a_profile_platform_is_one_of_amd64_arm64_any_and_anything_else_is_refused_at_load_747() {
    for good in ["amd64", "arm64", "any"] {
        let text = format!(
            "[profiles.p]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 60\nplatform = \"{good}\"\n"
        );
        assert!(DepotConfig::parse(&text).is_ok(), "{good}");
    }
    let text = "[profiles.p]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 60\nplatform = \"x86\"\n";
    let why = DepotConfig::parse(text).unwrap_err().to_string();
    assert!(
        why.contains("x86") && why.contains("amd64") && why.contains("any"),
        "{why}"
    );
}

struct Fleet {
    _dir: tempfile::TempDir,
    coordinator: Arc<Coordinator>,
    config: DepotConfig,
}

fn bus(id: &str, arch: Arch, total: ResourceRequest) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
    }
}

fn fleet(amd: Option<ResourceRequest>, arm: Option<ResourceRequest>) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    if let Some(total) = amd {
        backend.add_bus_info(bus("amd", Arch::Amd64, total));
    }
    if let Some(total) = arm {
        backend.add_bus_info(bus("arm", Arch::Arm64, total));
    }
    let mut config = config();
    config.server.state_dir = dir.path().join("state");
    let coordinator = Coordinator::open(config.clone(), None, backend, clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        coordinator,
        config,
    }
}

impl Fleet {
    fn submit(&self, profile: &str, key: &str, cpus: &str) -> TicketId {
        let request = self
            .config
            .request(PassengerSpec {
                cpu: Some(cpus.into()),
                memory: Some(format!("{cpus}GiB")),
                idempotency_key: Some(key.into()),
                ..spec(profile)
            })
            .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn bus_of(&self, passenger: TicketId) -> Option<String> {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .bus_id
    }
}

fn big() -> Option<ResourceRequest> {
    Some(size(32, 64))
}

fn busy() -> BusLoad {
    BusLoad {
        cpu_pct: 96,
        io_pct: 0,
        memory_pct: 1,
        load1_x100: 3000,
        cpu_busy_pct: Some(95),
    }
}

#[tokio::test]
async fn a_portable_passenger_goes_to_the_other_arch_when_its_own_is_full_747() {
    let fleet = fleet(Some(size(2, 2)), big());
    let filler = fleet.submit("pin-amd", "filler", "2");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(filler).as_deref(), Some("amd"));
    let portable = fleet.submit("portable", "portable", "1");
    fleet.tick().await;
    assert_eq!(fleet.state(portable), PassengerState::Running);
    assert_eq!(fleet.bus_of(portable).as_deref(), Some("arm"));
}

#[tokio::test]
async fn a_pinned_passenger_waits_for_its_own_arch_when_it_is_full_747() {
    let fleet = fleet(Some(size(2, 2)), big());
    let filler = fleet.submit("pin-amd", "filler", "2");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(filler).as_deref(), Some("amd"));
    for profile in ["pin-amd"] {
        let pinned = fleet.submit(profile, &format!("pinned-{profile}"), "1");
        fleet.tick().await;
        assert_eq!(fleet.state(pinned), PassengerState::Queued, "{profile}");
        assert_eq!(fleet.bus_of(pinned), None, "{profile}");
    }
}

#[tokio::test]
async fn a_portable_passenger_goes_to_the_other_arch_when_its_own_is_held_back_747() {
    let fleet = fleet(big(), big());
    fleet.coordinator.report_load("amd", busy());
    let portable = fleet.submit("portable", "portable", "1");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(portable).as_deref(), Some("arm"));
}

#[tokio::test]
async fn a_pinned_passenger_waits_when_its_own_arch_is_held_back_747() {
    let fleet = fleet(big(), big());
    fleet.coordinator.report_load("amd", busy());
    let pinned = fleet.submit("pin-amd", "pinned", "1");
    fleet.tick().await;
    assert_eq!(fleet.state(pinned), PassengerState::Queued);
    assert_eq!(fleet.bus_of(pinned), None);
}

#[tokio::test]
async fn a_portable_passenger_runs_on_the_other_arch_when_its_own_is_gone_747() {
    let fleet = fleet(None, big());
    let portable = fleet.submit("portable", "portable", "1");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(portable).as_deref(), Some("arm"));
}

#[tokio::test]
async fn a_pinned_passenger_never_runs_on_the_other_arch_when_its_own_is_gone_747() {
    let fleet = fleet(None, big());
    for profile in ["pin-amd"] {
        let pinned = fleet.submit(profile, &format!("pinned-{profile}"), "1");
        fleet.tick().await;
        assert_ne!(fleet.state(pinned), PassengerState::Running, "{profile}");
        assert_eq!(fleet.bus_of(pinned), None, "{profile}");
    }
}

async fn submitted_with(client_images: &[(&str, Arch)], flags: &[&str]) -> PassengerRequest {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let fake = FakeClient::new(config());
    let mut mine = config();
    let known = std::mem::take(&mut mine.images);
    for (alias, arch) in client_images {
        let image = known.values().find(|i| i.platform.arch == *arch).unwrap();
        mine.images.insert((*alias).into(), image.clone());
    }
    mine.client.workspace_roots = vec![source.path().to_path_buf()];
    let workspace = source.path().to_str().unwrap();
    let args = ["depot", "submit", "--workspace", workspace]
        .into_iter()
        .chain(flags.iter().copied())
        .chain(["--", "cargo", "test"]);
    let action: Action = DepotCli::try_parse_from(args).unwrap().action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    assert_eq!(
        run_with(action, &mine, &fake, true, sessions.path()).await,
        0
    );
    let mut page = fake.list(&ListQuery::default()).await.unwrap();
    assert_eq!(page.passengers.len(), 1);
    page.passengers.remove(0).request
}

#[tokio::test]
async fn a_client_without_an_image_list_uses_the_fleets_pair_747() {
    let pair = [
        ("rust".to_string(), Arch::Amd64),
        ("rust-arm64".to_string(), Arch::Arm64),
    ];
    for client_images in [&[][..], &[("rust", Arch::Amd64)][..]] {
        let by_profile = submitted_with(client_images, &["--profile", "portable"]).await;
        assert_eq!(alternatives(&by_profile), pair);
        let by_flag =
            submitted_with(client_images, &["--profile", "plain", "--platform", "any"]).await;
        assert_eq!(alternatives(&by_flag), pair);
    }
}

#[tokio::test]
async fn a_client_that_lists_a_pair_the_fleet_dropped_still_gets_its_passenger_in_747() {
    let request = submitted_with(
        &[("lonely", Arch::Amd64), ("lonely-arm64", Arch::Arm64)],
        &["--profile", "portable-lonely"],
    )
    .await;
    assert!(request.alternatives.is_empty());
    assert_eq!(request.image, "lonely");
}

#[tokio::test]
async fn a_client_without_an_image_list_keeps_its_pinned_passengers_as_they_were_747() {
    for flags in [
        &["--profile", "pin-amd"][..],
        &["--profile", "portable", "--platform", "amd64"],
        &["--profile", "portable-gpu"],
        &["--profile", "portable-lonely"],
    ] {
        let request = submitted_with(&[], flags).await;
        assert!(request.alternatives.is_empty(), "{flags:?}");
        assert_eq!(request.platform.arch, Arch::Amd64, "{flags:?}");
    }
}

#[tokio::test]
async fn an_explicit_any_over_a_pinned_or_gpu_profile_reads_the_fleets_images_805() {
    for profile in ["pin-amd", "portable-gpu"] {
        let request = submitted_with(&[], &["--profile", profile, "--platform", "any"]).await;
        assert_eq!(request.alternatives.len(), 2, "{profile}");
    }
}

#[tokio::test]
async fn an_explicit_any_over_a_pinned_profile_with_the_clients_own_images_805() {
    let request = submitted_with(
        &[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)],
        &["--profile", "pin-amd", "--platform", "any"],
    )
    .await;
    assert_eq!(request.alternatives.len(), 2);
}
