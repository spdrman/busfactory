use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, PassengerState, Platform, ResourceRequest,
    TicketId,
};
use serde_json::Value;

const GIB: u64 = 1 << 30;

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

struct Fleet {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    config: DepotConfig,
    coordinator: Arc<Coordinator>,
}

fn fleet(amd: Option<ResourceRequest>, arm: Option<ResourceRequest>, share: Option<f64>) -> Fleet {
    build(amd, arm, share, false)
}

fn keyed_fleet(
    amd: Option<ResourceRequest>,
    arm: Option<ResourceRequest>,
    share: Option<f64>,
) -> Fleet {
    build(amd, arm, share, true)
}

fn build(
    amd: Option<ResourceRequest>,
    arm: Option<ResourceRequest>,
    share: Option<f64>,
    runners: bool,
) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    if let Some(total) = amd {
        backend.add_bus_info(bus("amd", Arch::Amd64, total));
    }
    if let Some(total) = arm {
        backend.add_bus_info(bus("arm", Arch::Arm64, total));
    }
    let share = share.map_or(String::new(), |s| {
        format!("arch_share = {{ arm64 = {s} }}\n")
    });
    let engines = if runners {
        "bus_engines = { amd = \"tcp://127.0.0.1:1\", arm = \"tcp://127.0.0.1:1\" }\n"
    } else {
        ""
    };
    let mut config = DepotConfig::parse(&format!("[fleet]\n{engines}{share}")).unwrap();
    config.server.state_dir = dir.path().join("state");
    if runners {
        config.server.bus_url = Some("https://coordinator.local:8787".into());
    }
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

fn big() -> Option<ResourceRequest> {
    Some(size(32, 64))
}

fn spec(key: &str, cpus: u64) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some(cpus.to_string()),
        memory: Some(format!("{cpus}GiB")),
        image: Some("rust".into()),
        idempotency_key: Some(key.into()),
        ..PassengerSpec::default()
    }
}

impl Fleet {
    fn any_request(&self, key: &str, cpus: u64) -> PassengerRequest {
        self.config.any_arch(spec(key, cpus)).unwrap()
    }

    fn any_passenger(&self, key: &str, cpus: u64) -> TicketId {
        self.submit(&self.any_request(key, cpus))
    }

    fn keyed_any(&self, key: &str, cache: &str) -> TicketId {
        let request = self
            .config
            .any_arch(PassengerSpec {
                cache_key: Some(cache.into()),
                ..spec(key, 1)
            })
            .unwrap();
        self.submit(&request)
    }

    fn submit(&self, request: &PassengerRequest) -> TicketId {
        self.coordinator
            .submit(&alice(), request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.status(passenger).state
    }

    fn bus_of(&self, passenger: TicketId) -> Option<String> {
        self.status(passenger).trip.bus_id
    }

    fn running_on(&self, passengers: &[TicketId], bus: &str) -> usize {
        passengers
            .iter()
            .filter(|j| self.state(**j) != PassengerState::Queued)
            .filter(|j| self.bus_of(**j).as_deref() == Some(bus))
            .count()
    }

    fn passenger_count(&self) -> usize {
        self.coordinator
            .list(&alice(), &ListQuery::default())
            .unwrap()
            .passengers
            .len()
    }

    fn finish(&self, passenger: TicketId, exit: i32) {
        self.backend
            .finish(&service_name("local", passenger, 1), exit);
    }
}

async fn batch(fleet: &Fleet, passengers: usize) -> Vec<TicketId> {
    let all: Vec<TicketId> = (0..passengers)
        .map(|n| fleet.any_passenger(&format!("passenger-{n}"), 1))
        .collect();
    fleet.tick().await;
    all
}

#[test]
fn arch_share_is_read_from_the_fleet_table_and_defaults_to_empty_742() {
    assert_eq!(
        serde_json::to_value(DepotConfig::default().fleet).unwrap()["arch_share"],
        serde_json::json!({})
    );
    let config = DepotConfig::parse("[fleet]\narch_share = { arm64 = 0.25 }\n").unwrap();
    assert_eq!(config.fleet.arch_share.get(&Arch::Arm64), Some(&0.25));
}

#[test]
fn arch_share_outside_zero_to_one_or_for_an_unknown_arch_is_refused_742() {
    for text in [
        "[fleet]\narch_share = { arm64 = 1.5 }\n",
        "[fleet]\narch_share = { arm64 = -0.1 }\n",
        "[fleet]\narch_share = { amd64 = 0.6, arm64 = 0.6 }\n",
        "[fleet]\narch_share = { riscv = 0.25 }\n",
    ] {
        let refused = DepotConfig::parse(text).and_then(|c| c.validate());
        assert!(refused.is_err(), "{text} was accepted");
    }
    let fine =
        DepotConfig::parse("[fleet]\narch_share = { arm64 = 0.25 }\n").and_then(|c| c.validate());
    assert!(fine.is_ok());
}

#[test]
fn an_any_request_is_one_request_with_both_images_and_a_plain_one_has_none_742() {
    let fleet = fleet(big(), big(), None);
    let request = fleet.any_request("a", 1);
    let json = serde_json::to_value(&request).unwrap();
    let alternatives = json["alternatives"].as_array().unwrap();
    let images: Vec<&str> = alternatives
        .iter()
        .map(|a| a["image"].as_str().unwrap())
        .collect();
    assert_eq!(images, ["rust", "rust-arm64"]);
    let plain = fleet
        .config
        .request(PassengerSpec {
            platform: Some(Platform { arch: Arch::Amd64 }),
            ..spec("b", 1)
        })
        .unwrap();
    assert!(serde_json::to_value(plain)
        .unwrap()
        .get("alternatives")
        .is_none());
    let mut only_amd = fleet.config.clone();
    only_amd.images.remove("rust-arm64");
    let single = only_amd.any_arch(spec("c", 1)).unwrap();
    assert!(serde_json::to_value(single)
        .unwrap()
        .get("alternatives")
        .is_none());
}

#[test]
fn a_request_from_before_alternatives_still_parses_742() {
    let old: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "old",
    }))
    .unwrap();
    assert!(old.alternatives.is_empty());
}

#[test]
fn alternatives_that_do_not_match_the_approved_images_are_refused_at_admission_742() {
    let fleet = fleet(big(), big(), None);
    let mut request = fleet.any_request("a", 1);
    request.alternatives[1].image = "rust".into();
    assert!(fleet.config.admit(&request).is_err());
    let mut unknown = fleet.any_request("b", 1);
    unknown.alternatives[1].image = "nothing".into();
    assert!(fleet.config.admit(&unknown).is_err());
}

#[tokio::test]
async fn a_success_runs_the_command_once_and_never_starts_a_second_run_742() {
    let fleet = fleet(big(), big(), None);
    let passenger = fleet.any_passenger("one", 1);
    fleet.tick().await;
    assert_ne!(fleet.state(passenger), PassengerState::Queued);
    fleet.finish(passenger, 0);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Succeeded);
    assert_eq!(fleet.backend.creates(), 1);
    assert_eq!(fleet.passenger_count(), 1);
}

#[tokio::test]
async fn a_red_command_stays_red_and_does_not_run_again_on_the_other_arch_742() {
    let fleet = fleet(big(), big(), None);
    let passenger = fleet.any_passenger("red", 1);
    fleet.tick().await;
    fleet.finish(passenger, 1);
    fleet.tick().await;
    fleet.tick().await;
    let state = fleet.state(passenger);
    assert!(
        state.is_terminal() && state != PassengerState::Succeeded,
        "{state:?}"
    );
    assert_eq!(fleet.backend.creates(), 1);
    assert_eq!(fleet.passenger_count(), 1);
}

#[tokio::test]
async fn the_trip_records_the_chosen_platform_and_image_742() {
    let fleet = fleet(None, big(), None);
    let passenger = fleet.any_passenger("arm-only", 1);
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(status.trip.bus_id.as_deref(), Some("arm"));
    assert_eq!(status.request.platform.arch, Arch::Arm64);
    assert_eq!(status.request.image, "rust-arm64");
    let spec = fleet
        .backend
        .spec(&service_name("local", passenger, 1))
        .unwrap();
    assert_eq!(spec.platform.arch, Arch::Arm64);
    assert!(spec.image.contains("depot-rust"));
}

#[tokio::test]
async fn submitting_the_same_any_request_again_after_placement_is_a_repeat_742() {
    let fleet = fleet(None, big(), None);
    let request = fleet.any_request("again", 1);
    let first = fleet.submit(&request);
    fleet.tick().await;
    let again = fleet.coordinator.submit(&alice(), &request).unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.ticket_id, first);
}

#[tokio::test]
async fn a_full_bus_sends_the_passenger_to_the_other_arch_742() {
    let fleet = fleet(big(), Some(size(1, 1)), Some(0.9));
    let passengers: Vec<TicketId> = (0..3)
        .map(|n| fleet.any_passenger(&format!("big-{n}"), 2))
        .collect();
    fleet.tick().await;
    assert_eq!(fleet.running_on(&passengers, "arm"), 0);
    assert_eq!(fleet.running_on(&passengers, "amd"), 3);
    let fleet = self::fleet(Some(size(1, 1)), big(), Some(0.1));
    let passengers: Vec<TicketId> = (0..3)
        .map(|n| fleet.any_passenger(&format!("big-{n}"), 2))
        .collect();
    fleet.tick().await;
    assert_eq!(fleet.running_on(&passengers, "amd"), 0);
    assert_eq!(fleet.running_on(&passengers, "arm"), 3);
}

#[tokio::test]
async fn a_fleet_with_no_bus_of_one_arch_runs_the_passenger_on_the_other_742() {
    for (amd, arm, bus) in [(big(), None, "amd"), (None, big(), "arm")] {
        let fleet = fleet(amd, arm, Some(0.5));
        let passenger = fleet.any_passenger("only", 1);
        fleet.tick().await;
        assert_eq!(fleet.bus_of(passenger).as_deref(), Some(bus));
    }
}

#[tokio::test]
async fn with_both_buses_free_a_batch_follows_the_share_742() {
    let fleet = fleet(big(), big(), Some(0.25));
    let passengers = batch(&fleet, 8).await;
    assert_eq!(fleet.running_on(&passengers, "arm"), 2);
    assert_eq!(fleet.running_on(&passengers, "amd"), 6);
}

#[tokio::test]
async fn a_share_of_one_half_splits_a_batch_evenly_742() {
    let fleet = fleet(big(), big(), Some(0.5));
    let passengers = batch(&fleet, 8).await;
    assert_eq!(fleet.running_on(&passengers, "arm"), 4);
    assert_eq!(fleet.running_on(&passengers, "amd"), 4);
}

#[tokio::test]
async fn without_a_share_the_placement_score_decides_among_both_arches_742() {
    let fleet = fleet(big(), big(), None);
    let passengers = batch(&fleet, 6).await;
    assert_eq!(
        fleet.running_on(&passengers, "arm") + fleet.running_on(&passengers, "amd"),
        6
    );
    assert!(fleet.running_on(&passengers, "arm") > 0);
    assert!(fleet.running_on(&passengers, "amd") > 0);
}

#[tokio::test]
async fn a_queued_any_passenger_survives_a_coordinator_restart_and_then_runs_742() {
    let fleet = fleet(Some(size(1, 1)), Some(size(1, 1)), None);
    let passenger = fleet.any_passenger("waits", 1);
    let blocker_a = fleet.any_passenger("a", 1);
    let blocker_b = fleet.any_passenger("b", 1);
    fleet.tick().await;
    let waiting = [passenger, blocker_a, blocker_b]
        .into_iter()
        .find(|j| fleet.state(*j) == PassengerState::Queued)
        .unwrap();
    let running = [passenger, blocker_a, blocker_b]
        .into_iter()
        .filter(|j| *j != waiting)
        .collect::<Vec<_>>();
    let Fleet {
        dir,
        clock,
        backend,
        config,
        coordinator,
    } = fleet;
    drop(coordinator);
    let reopened = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    for done in running {
        backend.finish(&service_name("local", done, 1), 0);
    }
    for _ in 0..4 {
        reopened.reconcile().await.unwrap();
    }
    let status = reopened.status(&alice(), waiting).unwrap();
    assert_ne!(status.state, PassengerState::Queued);
    assert!(!status.request.alternatives.is_empty());
    drop(dir);
}

#[tokio::test]
async fn one_cache_key_runs_one_passenger_at_a_time_across_both_arches_742() {
    let fleet = keyed_fleet(big(), big(), Some(0.5));
    let first = fleet.keyed_any("first", "feature-x");
    let second = fleet.keyed_any("second", "feature-x");
    fleet.tick().await;
    assert_ne!(fleet.state(first), PassengerState::Queued);
    assert_eq!(fleet.state(second), PassengerState::Queued);
    let reason = fleet.status(second).reason.unwrap_or_default();
    assert!(reason.contains("waits for passenger"), "{reason}");
}

#[tokio::test]
async fn a_warm_cache_on_one_arch_attracts_the_next_passenger_over_the_share_742() {
    let fleet = keyed_fleet(None, big(), Some(0.0));
    let first = fleet.keyed_any("first", "feature-x");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(first).as_deref(), Some("arm"));
    fleet.coordinator.cancel(&alice(), first).unwrap();
    fleet.tick().await;
    fleet
        .backend
        .add_bus_info(bus("amd", Arch::Amd64, size(32, 64)));
    let second = fleet.keyed_any("second", "feature-x");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(second).as_deref(), Some("arm"));
    let other = fleet.any_passenger("unkeyed", 1);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(other).as_deref(), Some("amd"));
}

#[tokio::test]
async fn a_passenger_is_unschedulable_only_when_neither_arch_could_ever_hold_it_742() {
    let fleet = fleet(Some(size(2, 4)), Some(size(4, 8)), None);
    let fits_arm = fleet.any_passenger("fits-arm", 3);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(fits_arm).as_deref(), Some("arm"));
    let too_big = fleet.any_passenger("too-big", 6);
    fleet.tick().await;
    assert_eq!(fleet.state(too_big), PassengerState::Unschedulable);
}

#[tokio::test]
async fn the_head_of_the_queue_explains_room_on_both_arches_and_not_a_platform_clash_742() {
    let fleet = fleet(Some(size(2, 4)), Some(size(2, 4)), None);
    fleet.any_passenger("fill-a", 2);
    fleet.any_passenger("fill-b", 2);
    let waiting = fleet.any_passenger("waiting", 2);
    fleet.tick().await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    let status: Value = serde_json::to_value(fleet.status(waiting)).unwrap();
    let buses = status["placement"]["buses"].as_array().unwrap();
    assert_eq!(buses.len(), 2);
    for bus in buses {
        let kinds: Vec<&str> = bus["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["kind"].as_str().unwrap())
            .collect();
        assert!(!kinds.contains(&"platform"), "{bus}");
        assert!(!kinds.is_empty(), "{bus}");
    }
}

#[tokio::test]
async fn pinned_passengers_that_only_mention_alternatives_do_not_count_for_the_share_742() {
    let fleet = fleet(big(), big(), Some(0.25));
    for n in 0..2 {
        let mut pinned = fleet
            .config
            .request(PassengerSpec {
                platform: Some(Platform { arch: Arch::Amd64 }),
                ..spec(&format!("pinned-{n}"), 1)
            })
            .unwrap();
        pinned.argv = vec!["grep".into(), "alternatives".into()];
        fleet.submit(&pinned);
    }
    fleet.tick().await;
    let passenger = fleet.any_passenger("any", 1);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(passenger).as_deref(), Some("amd"));
}

#[tokio::test]
async fn a_queued_any_passenger_still_runs_after_the_image_of_the_other_arch_is_gone_742() {
    let fleet = fleet(None, big(), None);
    let passenger = fleet.any_passenger("waits", 1);
    let Fleet {
        dir,
        clock,
        backend,
        mut config,
        coordinator,
    } = fleet;
    drop(coordinator);
    config.images.remove("rust");
    let reopened = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    for _ in 0..3 {
        reopened.reconcile().await.unwrap();
    }
    let status = reopened.status(&alice(), passenger).unwrap();
    assert_eq!(
        status.trip.bus_id.as_deref(),
        Some("arm"),
        "{:?}",
        status.reason
    );
    assert_eq!(backend.creates(), 1);
    drop(dir);
}

fn pinned_to(fleet: &Fleet, key: &str, cpus: u64, arch: Arch) -> TicketId {
    let image = if arch == Arch::Arm64 {
        "rust-arm64"
    } else {
        "rust"
    };
    let request = fleet
        .config
        .request(PassengerSpec {
            image: Some(image.into()),
            platform: Some(Platform { arch }),
            ..spec(key, cpus)
        })
        .unwrap();
    fleet.submit(&request)
}

#[tokio::test]
async fn a_keyed_job_with_a_warm_cache_on_both_arches_takes_the_free_warm_bus_805() {
    let fleet = keyed_fleet(None, Some(size(4, 8)), None);
    let first = fleet.keyed_any("first", "k");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(first).as_deref(), Some("arm"));
    fleet.coordinator.cancel(&alice(), first).unwrap();
    fleet.tick().await;
    fleet
        .backend
        .add_bus_info(bus("amd", Arch::Amd64, size(4, 8)));
    let fill = pinned_to(&fleet, "fill-arm", 4, Arch::Arm64);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(fill).as_deref(), Some("arm"));
    let second = fleet.keyed_any("second", "k");
    fleet.tick().await;
    fleet.clock.advance(121_000);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(second).as_deref(), Some("amd"));
    fleet.coordinator.cancel(&alice(), second).unwrap();
    fleet.coordinator.cancel(&alice(), fill).unwrap();
    fleet.tick().await;
    let fill = pinned_to(&fleet, "fill-amd", 4, Arch::Amd64);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(fill).as_deref(), Some("amd"));
    let third = fleet.keyed_any("third", "k");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(third).as_deref(), Some("arm"));
}

#[tokio::test]
async fn the_queue_says_when_one_arch_can_never_hold_a_wide_portable_job_805() {
    let fleet = fleet(Some(size(8, 32)), Some(size(6, 32)), None);
    let fill = pinned_to(&fleet, "fill", 8, Arch::Amd64);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(fill).as_deref(), Some("amd"));
    let wide = fleet.submit(&fleet.config.request(spec("wide", 8)).unwrap());
    fleet.tick().await;
    assert_eq!(fleet.state(wide), PassengerState::Queued);
    let reason = fleet.status(wide).reason.unwrap_or_default();
    assert!(reason.contains("arm can never hold"), "{reason}");
}

#[tokio::test]
async fn a_warm_bus_that_can_never_hold_the_job_is_not_waited_for_805() {
    let fleet = keyed_fleet(None, Some(size(6, 32)), None);
    let first = fleet.keyed_any("first", "k");
    fleet.tick().await;
    assert_eq!(fleet.bus_of(first).as_deref(), Some("arm"));
    fleet.coordinator.cancel(&alice(), first).unwrap();
    fleet.tick().await;
    fleet
        .backend
        .add_bus_info(bus("amd", Arch::Amd64, size(8, 32)));
    let wide = fleet
        .config
        .request(PassengerSpec {
            cache_key: Some("k".into()),
            ..spec("wide", 8)
        })
        .unwrap();
    let wide = fleet.submit(&wide);
    fleet.tick().await;
    assert_eq!(fleet.bus_of(wide).as_deref(), Some("amd"));
}
