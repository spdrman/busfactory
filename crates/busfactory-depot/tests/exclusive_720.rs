use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{ServiceSpec, service_name};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{TicketId, PassengerRequest, PassengerState, ResourceRequest};

const GIB: u64 = 1 << 30;

const BENCH_BUS: &str = r#"
[buses.bench]
labels = ["bench"]
exclusive = ["bench"]
"#;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(toml: &str, buses: &[&str]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
    let mut config = DepotConfig::parse(toml).unwrap();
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

fn request(key: &str, cpus: u64, requires: &[&str]) -> PassengerRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if !requires.is_empty() {
        wanted["requires"] = serde_json::json!(requires);
    }
    serde_json::from_value(wanted).unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, cpus, requires))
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

    fn placed_on(&self, passenger: TicketId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", passenger, 1))
    }
}

#[tokio::test]
async fn issue_720_an_exclusive_bus_takes_a_passenger_that_requires_its_labels() {
    let fleet = fleet(BENCH_BUS, &["open", "bench"]);
    let passenger = fleet.submit("bench-720", 1, &["bench"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    let spec = fleet.placed_on(passenger).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==bench"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn issue_720_a_passenger_with_no_requirement_never_lands_on_an_exclusive_bus() {
    let fleet = fleet(BENCH_BUS, &["bench"]);
    let passenger = fleet.submit("plain-720", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let reason = fleet.reason(passenger);
    assert!(
        reason.contains("bench takes only passengers that require bench"),
        "{reason}"
    );
    assert!(fleet.placed_on(passenger).is_none());
}

#[tokio::test]
async fn issue_720_a_passenger_with_no_requirement_goes_to_the_open_bus_instead() {
    let fleet = fleet(BENCH_BUS, &["bench", "open"]);
    let passenger = fleet.submit("plain-720", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    let spec = fleet.placed_on(passenger).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==open"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn issue_720_a_busy_open_bus_does_not_push_passengers_onto_the_exclusive_one() {
    let fleet = fleet(BENCH_BUS, &["open", "bench"]);
    let first = fleet.submit("first-720", 4, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    let second = fleet.submit("second-720", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.placed_on(second).is_none());
}

#[tokio::test]
async fn issue_720_a_passenger_must_require_every_exclusive_label_to_use_the_bus() {
    let fleet = fleet(
        r#"
[buses.both]
labels = ["gpu", "bench"]
exclusive = ["gpu", "bench"]
"#,
        &["both"],
    );
    let passenger = fleet.submit("half-720", 1, &["gpu"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let reason = fleet.reason(passenger);
    assert!(
        reason.contains("both takes only passengers that require gpu, bench"),
        "{reason}"
    );
}

#[test]
fn issue_720_exclusive_must_name_labels_the_bus_has() {
    let refused = DepotConfig::parse(
        r#"
[buses.bench]
labels = ["fast-disk"]
exclusive = ["bench"]
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("buses.bench: exclusive label \"bench\" is not one of its labels"),
        "{refused}"
    );
}

#[tokio::test]
async fn issue_720_buses_say_a_bus_takes_only_its_label_and_which() {
    let fleet = fleet(BENCH_BUS, &["open", "bench"]);
    let reply = fleet.coordinator.buses().await;
    let lines = bus_lines(&reply);
    let bench = lines.iter().find(|l| l.starts_with("bench")).unwrap();
    assert!(bench.contains("[bench] only bench passengers"), "{bench}");
    let open = lines.iter().find(|l| l.starts_with("open")).unwrap();
    assert!(!open.contains("only"), "{open}");
}
