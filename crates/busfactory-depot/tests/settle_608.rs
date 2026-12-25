use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::backend::{service_name, TaskState};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    ErrorCode, OutcomeKind, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;
const ALICE: &str = "alice-token-0123456789";

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    dir: tempfile::TempDir,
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
        dir,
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
async fn a_forced_cancel_settles_a_passenger_the_manager_cannot_stop() {
    let fleet = fleet();
    let never_started = fleet.stuck_cancel("a", false).await;
    let started = fleet.stuck_cancel("b", true).await;
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), never_started)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::Cancelled);
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), started)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::OutcomeUnknown);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.state(never_started), PassengerState::Cancelled);
    assert_eq!(fleet.state(started), PassengerState::OutcomeUnknown);
    let outcome = fleet
        .coordinator
        .status(&alice(), never_started)
        .unwrap()
        .trip
        .outcome
        .unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::Cancelled);
}

#[tokio::test]
async fn a_forced_cancel_removes_the_service_when_it_can_and_touches_nobody_else() {
    let fleet = fleet();
    let target = fleet.submit("a");
    let other = fleet.submit("b");
    fleet.tick().await;
    fleet.tick().await;
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), target)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::Cancelled);
    assert!(!fleet.backend.has_service(&fleet.name(target)));
    assert!(fleet.backend.has_service(&fleet.name(other)));
    assert_eq!(fleet.state(other), PassengerState::Running);
}

#[tokio::test]
async fn a_forced_cancel_is_for_the_owner_and_leaves_a_finished_passenger_alone() {
    let fleet = fleet();
    let passenger = fleet.submit("a");
    fleet.tick().await;
    fleet.tick().await;
    fleet.backend.finish(&fleet.name(passenger), 0);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Succeeded);
    let bob = Principal {
        name: "bob".into(),
        operator: false,
    };
    let denied = fleet
        .coordinator
        .cancel_force(&bob, passenger)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), passenger)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::Succeeded);
}

#[tokio::test]
async fn a_passenger_stuck_in_cancel_requested_can_be_retried() {
    let fleet = fleet();
    let never_started = fleet.stuck_cancel("a", false).await;
    let first = fleet.coordinator.status(&alice(), never_started).unwrap();
    fleet
        .coordinator
        .release_cancel(&alice(), never_started)
        .await
        .unwrap();
    let reply = fleet
        .coordinator
        .retry(&alice(), never_started, false)
        .unwrap();
    assert_eq!(reply.trip_number, 2);
    assert_eq!(reply.previous_trip_id, first.trip.id);
    assert_eq!(fleet.state(never_started), PassengerState::Queued);

    let started = fleet.stuck_cancel("b", true).await;
    fleet
        .coordinator
        .release_cancel(&alice(), started)
        .await
        .unwrap();
    let refused = fleet
        .coordinator
        .retry(&alice(), started, false)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::RetryNeedsAcknowledge);
    let reply = fleet.coordinator.retry(&alice(), started, true).unwrap();
    assert_eq!(
        (reply.trip_number, reply.previous_outcome_unknown),
        (2, true)
    );
}

#[tokio::test]
async fn a_passenger_in_any_terminal_state_can_be_retried() {
    let fleet = fleet();
    let failed = fleet.submit("f");
    let cancelled = fleet.submit("c");
    fleet.tick().await;
    fleet.tick().await;
    fleet.backend.finish(&fleet.name(failed), 3);
    fleet.coordinator.cancel(&alice(), cancelled).unwrap();
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(failed), PassengerState::Failed);
    assert_eq!(fleet.state(cancelled), PassengerState::Cancelled);
    for passenger in [failed, cancelled] {
        let reply = fleet.coordinator.retry(&alice(), passenger, false).unwrap();
        assert_eq!(reply.trip_number, 2);
    }
}

#[tokio::test]
async fn the_cancel_force_flag_travels_over_http() {
    let fleet = fleet();
    let path = fleet.dir.path().join("tokens.json");
    let tokens = serde_json::json!({"tokens": [{"principal": "alice", "token": ALICE}]});
    std::fs::write(&path, tokens.to_string()).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(server::serve(
        fleet.coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let file = fleet.dir.path().join("alice.token");
    std::fs::write(&file, ALICE).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://localhost:{}", address.port());
    config.client.token_file = Some(file);
    let client = HttpClient::connect(&config).unwrap();
    let passenger = fleet.stuck_cancel("a", false).await;
    let reply = client.force_cancel(passenger).await.unwrap();
    assert_eq!(reply.state, PassengerState::Cancelled);
}
