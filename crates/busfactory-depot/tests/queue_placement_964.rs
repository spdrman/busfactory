use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn fleet(config: &str, buses: &[(&str, u64)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, cpus) in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 64 * GIB,
            },
        );
    }
    let mut config = DepotConfig::parse(config).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str, queue: &str, cpus: u64, seconds: u64) -> TicketId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": seconds,
            "idempotency_key": key,
        });
        if !queue.is_empty() {
            wanted["queue"] = serde_json::json!(queue);
        }
        let request: PassengerRequest = serde_json::from_value(wanted).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn placed_on(&self, passenger: TicketId) -> Option<Launch> {
        self.backend.spec(&service_name("local", passenger, 1))
    }

    fn lands_on(&self, passenger: TicketId, bus: &str) -> bool {
        self.placed_on(passenger)
            .is_some_and(|spec| spec.bus.as_deref() == Some(bus))
    }
}

const BENCH: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
"#;

const SHARED: &str = r#"
[buses.shared]
[buses.spare]

[queues.hi]
buses = ["shared"]
priority = 90

[queues.lo]
buses = ["shared"]
priority = 10
"#;

#[tokio::test]
async fn a_bench_queue_passenger_lands_on_the_bench_bus_without_requiring_bench_968() {
    let fleet = fleet(BENCH, &[("plain", 4), ("colima", 4)]);
    let passenger = fleet.submit("bench", "bench", 2, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert!(fleet.lands_on(passenger, "colima"));
}

#[tokio::test]
async fn two_bench_passengers_never_overlap_on_the_bench_bus_968() {
    let fleet = fleet(BENCH, &[("plain", 4), ("colima", 4)]);
    let first = fleet.submit("first", "bench", 1, 600);
    let second = fleet.submit("second", "bench", 1, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.placed_on(second).is_none());
    let reason = fleet.reason(second);
    assert!(
        reason.contains("one bench passenger at a time on colima (1/1)"),
        "{reason}"
    );
}

#[tokio::test]
async fn a_passenger_of_another_queue_does_not_take_the_bench_bus_968() {
    let fleet = fleet(BENCH, &[("colima", 4), ("plain", 4)]);
    let first = fleet.submit("first", "", 4, 600);
    let second = fleet.submit("second", "", 1, 600);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "plain"));
    assert_eq!(fleet.state(second), PassengerState::Queued);
}

#[tokio::test]
async fn a_higher_queue_goes_first_on_a_shared_bus_968() {
    let fleet = fleet(SHARED, &[("shared", 4)]);
    let low = fleet.submit("low", "lo", 4, 600);
    let high = fleet.submit("high", "hi", 4, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(high), PassengerState::Running);
    assert_eq!(fleet.state(low), PassengerState::Queued);
}

#[tokio::test]
async fn max_running_holds_passengers_back_with_the_named_reason_968() {
    let fleet = fleet(
        "[buses.big]\n[buses.spare]\n[queues.e2e]\nbuses = [\"big\"]\nmax_running = 2\n",
        &[("big", 16)],
    );
    let ids: Vec<TicketId> = (0..3)
        .map(|n| fleet.submit(&format!("e2e-{n}"), "e2e", 1, 600))
        .collect();
    fleet.tick().await;
    assert_eq!(fleet.state(ids[0]), PassengerState::Running);
    assert_eq!(fleet.state(ids[1]), PassengerState::Running);
    assert_eq!(fleet.state(ids[2]), PassengerState::Queued);
    let reason = fleet.reason(ids[2]);
    assert!(
        reason.contains("queue e2e is at its limit of 2 running"),
        "{reason}"
    );
}

#[tokio::test]
async fn a_passenger_whose_queue_can_never_hold_it_is_unschedulable_naming_the_queue_968() {
    let fleet = fleet(
        "[buses.small]\n[buses.big]\n[queues.tiny]\nbuses = [\"small\"]\n",
        &[("small", 2), ("big", 16)],
    );
    let passenger = fleet.submit("wide", "tiny", 8, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    assert!(fleet.placed_on(passenger).is_none());
    let reason = fleet.reason(passenger);
    assert!(reason.contains("queue tiny"), "{reason}");
}

#[tokio::test]
async fn a_waiting_queue_head_keeps_its_barrier_against_a_lower_queue_on_a_shared_bus_968() {
    let fleet = fleet(SHARED, &[("shared", 4)]);
    let running = fleet.submit("running", "hi", 2, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(running), PassengerState::Running);
    let small = fleet.submit("small", "lo", 2, 3600);
    let head = fleet.submit("head", "hi", 4, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(fleet.state(small), PassengerState::Queued);
    assert!(fleet.placed_on(small).is_none());
}

#[tokio::test]
async fn a_waiting_head_of_a_lower_queue_still_gets_its_barrier_while_a_higher_queue_waits_on_its_cap_968(
) {
    let fleet = fleet(BENCH, &[("plain", 4), ("colima", 4)]);
    let bench_running = fleet.submit("bench-running", "bench", 1, 600);
    let filler = fleet.submit("filler", "", 2, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(bench_running), PassengerState::Running);
    assert_eq!(fleet.state(filler), PassengerState::Running);
    fleet.submit("bench-waiting", "bench", 1, 600);
    let head = fleet.submit("head", "", 4, 600);
    let small = fleet.submit("small", "", 2, 3600);
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(fleet.state(small), PassengerState::Queued);
    assert!(fleet.placed_on(small).is_none());
}

const DERIVED: &str = r#"
[buses.colima]
labels = ["bench"]
exclusive = ["bench"]
"#;

#[tokio::test]
async fn with_no_queues_a_passenger_only_the_exclusive_bus_could_hold_keeps_its_hint_968() {
    let fleet = fleet(DERIVED, &[("open", 4), ("colima", 8)]);
    let passenger = fleet.submit("wide", "", 6, 600);
    fleet.tick().await;
    let reason = fleet.reason(passenger);
    assert_eq!(
        fleet.state(passenger),
        PassengerState::Unschedulable,
        "{reason}"
    );
    assert!(
        reason.contains("colima takes only passengers that require bench"),
        "{reason}"
    );
}

#[tokio::test]
async fn with_no_queues_the_unschedulable_wording_names_no_queue_968() {
    let fleet = fleet(DERIVED, &[("open", 4), ("colima", 8)]);
    let passenger = fleet.submit("huge", "", 16, 600);
    fleet.tick().await;
    let reason = fleet.reason(passenger);
    assert_eq!(
        fleet.state(passenger),
        PassengerState::Unschedulable,
        "{reason}"
    );
    assert!(!reason.contains("(queue"), "{reason}");
}
