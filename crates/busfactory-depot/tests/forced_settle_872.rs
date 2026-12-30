use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, TaskState};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Availability, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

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

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, 1)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn reserved_nano_cpus(&self) -> u64 {
        let reply = self.coordinator.buses().await;
        reply.buses[0].reserved.unwrap_or_default().nano_cpus
    }
}

#[tokio::test]
async fn a_forced_cancel_settles_an_unknown_trip_and_frees_its_seat_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    let second = fleet.submit("b");
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert_eq!(fleet.state(second), PassengerState::Queued);
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::OutcomeUnknown);
    assert!(fleet.reserved_nano_cpus().await > 0);

    let reply = fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::Cancelled);
    assert_eq!(fleet.reserved_nano_cpus().await, 0);

    fleet.backend.set_availability("w1", Availability::Ready);
    fleet.backend.unstick_removal(&name);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(second), PassengerState::Running);
    assert!(!fleet.backend.has_service(&name));
}

#[tokio::test]
async fn the_forced_settle_leaves_an_audit_row_with_who_and_why_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    fleet.tick().await;
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::OutcomeUnknown);
    fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    let rows = fleet.coordinator.audit_since(0).unwrap();
    let row = rows
        .iter()
        .find(|e| e.kind == "cancel_force" && e.subject == first.to_string())
        .unwrap();
    assert_eq!(row.actor, "alice");
    assert_eq!(row.detail["state"], "outcome_unknown");
    assert_eq!(row.detail["settled"], true);
    assert!(row.detail["why"].as_str().is_some_and(|w| !w.is_empty()));
}
