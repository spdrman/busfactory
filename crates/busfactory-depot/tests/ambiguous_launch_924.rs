use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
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
    fn submit(&self, key: &str) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 4_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }
}

#[tokio::test]
async fn a_lost_launch_answer_with_nothing_found_never_launches_twice_924() {
    let fleet = fleet();
    fleet.backend.lose_next_launch_request();
    let passenger = fleet.submit("a");
    for _ in 0..4 {
        fleet.tick().await;
    }
    assert_eq!(fleet.backend.creates(), 0);
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn a_lost_launch_answer_with_the_job_found_is_adopted_924() {
    let fleet = fleet();
    fleet
        .backend
        .fail_next_create(busfactory_depot_core::driver::DriverErrorKind::Ambiguous);
    let passenger = fleet.submit("a");
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.backend.creates(), 1);
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn a_quarantined_launch_holds_its_seat_against_the_next_passenger_924() {
    let fleet = fleet();
    fleet.backend.lose_next_launch_request();
    let first = fleet.submit("a");
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.state(first), PassengerState::OutcomeUnknown);
    let second = fleet.submit("b");
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 0);
}
