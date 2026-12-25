use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    ErrorCode, PassengerRequest, PassengerState, ResourceRequest, TicketId,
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
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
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

fn request(key: &str) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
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

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, 1)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn stuck_cancel(&self, key: &str, running: bool) -> TicketId {
        let passenger = self.submit(key);
        self.tick().await;
        if !running {
            self.backend
                .set_task(&self.name(passenger), TaskState::Starting, None);
        }
        self.tick().await;
        self.backend.stick_removal(&self.name(passenger));
        self.coordinator.cancel(&alice(), passenger).unwrap();
        self.tick().await;
        assert_eq!(self.state(passenger), PassengerState::CancelRequested);
        passenger
    }
}

#[tokio::test]
async fn a_retry_of_a_stuck_cancel_has_the_old_service_asked_to_go_first() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", true).await;
    let before = fleet.backend.removals();
    fleet
        .coordinator
        .release_cancel(&alice(), passenger)
        .await
        .unwrap();
    assert!(fleet.backend.removals() > before);
    let reply = fleet.coordinator.retry(&alice(), passenger, true).unwrap();
    assert_eq!(reply.trip_number, 2);
}

#[tokio::test]
async fn the_old_service_is_gone_before_the_new_trip_exists() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", false).await;
    fleet.backend.unstick_removal(&fleet.name(passenger));
    fleet
        .coordinator
        .release_cancel(&alice(), passenger)
        .await
        .unwrap();
    assert!(!fleet.backend.has_service(&fleet.name(passenger)));
    fleet.coordinator.retry(&alice(), passenger, false).unwrap();
}

#[tokio::test]
async fn a_retry_is_refused_while_the_backend_cannot_be_asked() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", false).await;
    fleet.backend.set_unavailable(true);
    assert!(fleet
        .coordinator
        .release_cancel(&alice(), passenger)
        .await
        .is_err());
    let refused = fleet
        .coordinator
        .retry(&alice(), passenger, false)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidState);
    assert_eq!(fleet.state(passenger), PassengerState::CancelRequested);
}
