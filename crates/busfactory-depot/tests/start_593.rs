use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;
const PAST_START_TIMEOUT: u64 = 601_000;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 3600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Fleet {
    fn submit(&self, key: &str) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key))
            .unwrap()
            .ticket_id
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, self.status(passenger).trip.number)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn start_that_never_happens(&self, key: &str) -> TicketId {
        let passenger = self.submit(key);
        self.tick().await;
        self.backend
            .set_task(&self.name(passenger), TaskState::Starting, None);
        self.tick().await;
        assert_eq!(self.status(passenger).state, PassengerState::Starting);
        passenger
    }
}

#[tokio::test]
async fn a_passenger_that_does_not_start_in_time_goes_back_in_the_queue_and_lands_elsewhere() {
    let fleet = fleet(&["w1", "w2"]);
    let passenger = fleet.start_that_never_happens("a").await;
    let first = fleet.status(passenger);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.tick().await;
    fleet.tick().await;
    let now = fleet.status(passenger);
    assert_eq!(now.trip.number, 2);
    assert_eq!(now.state, PassengerState::Running);
    assert_ne!(now.trip.bus_id, first.trip.bus_id);
    assert_eq!(fleet.backend.creates(), 2);
    assert!(!fleet
        .backend
        .has_service(&service_name("local", passenger, 1)));
}

#[tokio::test]
async fn nothing_is_made_again_until_the_old_service_is_confirmed_gone() {
    let fleet = fleet(&["w1", "w2"]);
    let passenger = fleet.start_that_never_happens("a").await;
    fleet.backend.stick_removal(&fleet.name(passenger));
    fleet.clock.advance(PAST_START_TIMEOUT);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.backend.creates(), 1);
    assert_eq!(fleet.status(passenger).trip.number, 1);
    fleet
        .backend
        .unstick_removal(&service_name("local", passenger, 1));
    fleet.clock.advance(61_000);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.status(passenger).trip.number, 2);
    assert_eq!(fleet.backend.creates(), 2);
}

#[tokio::test]
async fn the_bus_that_did_not_start_it_cools_down() {
    let fleet = fleet(&["w1"]);
    let passenger = fleet.start_that_never_happens("a").await;
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).trip.number, 2);
    assert_eq!(fleet.status(passenger).state, PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 1);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 2);
}

#[tokio::test]
async fn a_passenger_that_keeps_not_starting_stops_after_three_trips() {
    let fleet = fleet(&["w1"]);
    let passenger = fleet.start_that_never_happens("a").await;
    for round in 0..5 {
        fleet.clock.advance(PAST_START_TIMEOUT);
        fleet.tick().await;
        fleet.tick().await;
        fleet.clock.advance(PAST_START_TIMEOUT);
        fleet.tick().await;
        let status = fleet.status(passenger);
        if status.state.is_terminal() {
            break;
        }
        assert!(round < 4, "{:?}", status.state);
        fleet
            .backend
            .set_task(&fleet.name(passenger), TaskState::Starting, None);
        fleet.tick().await;
    }
    let status = fleet.status(passenger);
    assert_eq!(status.state, PassengerState::TimedOut);
    assert_eq!(status.trip.number, 3);
    assert_eq!(fleet.backend.creates(), 3);
}

#[tokio::test]
async fn a_running_passenger_is_not_a_start_timeout() {
    let fleet = fleet(&["w1", "w2"]);
    let passenger = fleet.submit("a");
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    assert_eq!(fleet.status(passenger).trip.number, 1);
}

#[tokio::test]
async fn a_starting_passenger_says_what_the_engine_is_doing() {
    let fleet = fleet(&["w1"]);
    let passenger = fleet.start_that_never_happens("a").await;
    let reason = fleet.status(passenger).reason.unwrap_or_default();
    assert!(reason.contains("starting"), "{reason:?}");
}
