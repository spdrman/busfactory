use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn fleet(buses: &[&str]) -> Fleet {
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
    let mut config =
        DepotConfig::parse("[buses.colima]\nlabels = [\"bench\"]\nexclusive = [\"bench\"]\n")
            .unwrap();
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
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> TicketId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "bench"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        });
        if !requires.is_empty() {
            wanted["requires"] = serde_json::json!(requires);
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

    fn placed_on(&self, passenger: TicketId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", passenger, 1))
    }

    fn lands_on(&self, passenger: TicketId, bus: &str) -> bool {
        self.placed_on(passenger).is_some_and(|spec| {
            spec.constraints
                .iter()
                .any(|c| c == &format!("node.id=={bus}"))
        })
    }
}

#[tokio::test]
async fn a_passenger_that_does_not_require_bench_waits_instead_of_taking_the_bench_bus() {
    let fleet = fleet(&["plain", "colima"]);
    let first = fleet.submit("first", 4, &[]);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "plain"));
    let second = fleet.submit("second", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.placed_on(second).is_none());
    let reason = fleet.reason(second);
    assert!(
        reason.contains("colima takes only passengers that require bench"),
        "{reason}"
    );
}

#[tokio::test]
async fn a_passenger_that_requires_bench_lands_on_the_bench_bus() {
    let fleet = fleet(&["plain", "colima"]);
    let passenger = fleet.submit("bench", 2, &["bench"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert!(fleet.lands_on(passenger, "colima"));
}

#[tokio::test]
async fn a_passenger_only_the_bench_bus_could_hold_is_unschedulable_with_the_reason() {
    let fleet = fleet(&["colima"]);
    let passenger = fleet.submit("plain", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    assert!(fleet.placed_on(passenger).is_none());
    let reason = fleet.reason(passenger);
    assert!(reason.contains("colima"), "{reason}");
    assert!(
        reason.contains("only passengers that require bench"),
        "{reason}"
    );
}

#[tokio::test]
async fn the_bus_observation_and_the_buses_list_say_the_bus_takes_only_bench_passengers() {
    let fleet = fleet(&["plain", "colima"]);
    let reply = fleet.coordinator.buses().await;
    let colima = reply.buses.iter().find(|w| w.id == "colima").unwrap();
    let json = serde_json::to_value(colima).unwrap();
    assert_eq!(json["exclusive"], serde_json::json!(["bench"]), "{json}");
    let lines = bus_lines(&reply);
    let line = lines.iter().find(|l| l.starts_with("colima")).unwrap();
    assert!(line.contains("only bench passengers"), "{line}");
    let plain = lines.iter().find(|l| l.starts_with("plain")).unwrap();
    assert!(!plain.contains("only"), "{plain}");
}
