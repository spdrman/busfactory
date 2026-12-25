use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState, MAX_TRIPS};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, Limits};
use busfactory_depot_core::fake::FakeBackend;
#[path = "common/runner_rig.rs"]
mod rig;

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
    config: DepotConfig,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    _dir: tempfile::TempDir,
}

fn fleet(limits: serde_json::Value) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in ["w1", "w2"] {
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
    config.limits = serde_json::from_value::<Limits>(limits).unwrap();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        config,
        clock,
        backend,
        coordinator,
        _dir: dir,
    }
}

fn request(key: &str, retries: u32) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "retries": retries,
    }))
    .unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, retries: u32) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, retries))
            .unwrap()
            .ticket_id
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn lose(&self, passenger: TicketId) {
        self.tick().await;
        let number = self.status(passenger).trip.number;
        self.backend.set_task(
            &service_name("local", passenger, number),
            TaskState::Rejected,
            None,
        );
        self.tick().await;
    }

    async fn wait_out(&self, ms: u64) {
        self.clock.advance(ms);
        self.tick().await;
    }
}

fn quiet() -> serde_json::Value {
    serde_json::json!({})
}

#[tokio::test]
async fn an_infrastructure_failure_is_retried_after_a_delay() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 2);
    fleet.lose(passenger).await;
    let status = fleet.status(passenger);
    assert_eq!(status.trip.number, 2);
    assert_eq!(status.state, PassengerState::Queued);
    fleet.wait_out(5_000).await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Queued);
    fleet.wait_out(60_000).await;
    assert_ne!(fleet.status(passenger).state, PassengerState::Queued);
}

#[tokio::test]
async fn the_budget_is_never_exceeded_even_across_restarts() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 2);
    fleet.lose(passenger).await;
    fleet.wait_out(10 * 60_000).await;
    drop(fleet.coordinator);
    let coordinator = Coordinator::open(
        fleet.config.clone(),
        None,
        fleet.backend.clone(),
        fleet.clock.clone(),
    )
    .unwrap();
    let fleet = Fleet {
        coordinator,
        ..fleet
    };
    fleet.lose(passenger).await;
    assert_eq!(fleet.status(passenger).trip.number, 3);
    fleet.wait_out(10 * 60_000).await;
    fleet.lose(passenger).await;
    fleet.wait_out(10 * 60_000).await;
    let status = fleet.status(passenger);
    assert_eq!(status.trip.number, 3);
    assert_eq!(status.state, PassengerState::InfrastructureFailed);
}

#[tokio::test]
async fn a_passenger_that_asked_for_nothing_is_never_retried() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 0);
    fleet.lose(passenger).await;
    fleet.wait_out(10 * 60_000).await;
    let status = fleet.status(passenger);
    assert_eq!(status.trip.number, 1);
    assert_eq!(status.state, PassengerState::InfrastructureFailed);
}

#[tokio::test]
async fn an_unknown_outcome_and_a_cancel_are_never_retried() {
    let fleet = fleet(quiet());
    let lost = fleet.submit("lost", 2);
    fleet.tick().await;
    fleet
        .backend
        .set_task(&service_name("local", lost, 1), TaskState::Orphaned, None);
    fleet.tick().await;
    fleet.wait_out(10 * 60_000).await;
    assert_eq!(fleet.status(lost).state, PassengerState::OutcomeUnknown);
    assert_eq!(fleet.status(lost).trip.number, 1);

    let cancelled = fleet.submit("cancelled", 2);
    fleet.tick().await;
    fleet.coordinator.cancel(&alice(), cancelled).unwrap();
    fleet.tick().await;
    fleet.wait_out(10 * 60_000).await;
    assert_eq!(fleet.status(cancelled).trip.number, 1);
}

#[tokio::test]
async fn a_request_over_the_ceiling_is_refused_not_clamped() {
    let fleet = fleet(quiet());
    let refused = fleet
        .coordinator
        .submit(&alice(), &request("a", 3))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(
        refused.message.contains("max_auto_retries"),
        "{}",
        refused.message
    );
    assert!(fleet.coordinator.submit(&alice(), &request("b", 2)).is_ok());
}

#[tokio::test]
async fn the_hourly_brake_holds_retries_as_queued_with_the_reason() {
    let fleet = fleet(serde_json::json!({"max_auto_retries_per_hour": 1}));
    let first = fleet.submit("a", 2);
    let second = fleet.submit("b", 2);
    fleet.tick().await;
    for passenger in [first, second] {
        fleet.backend.set_task(
            &service_name("local", passenger, 1),
            TaskState::Rejected,
            None,
        );
    }
    fleet.tick().await;
    fleet.wait_out(2 * 60_000).await;
    assert_ne!(fleet.status(first).state, PassengerState::Queued);
    let held = fleet.status(second);
    assert_eq!(held.trip.number, 2);
    assert_eq!(held.state, PassengerState::Queued);
    assert!(
        held.reason.unwrap_or_default().contains("retr"),
        "the held retry says why"
    );
    fleet.wait_out(61 * 60_000).await;
    assert_ne!(fleet.status(second).state, PassengerState::Queued);
}

#[tokio::test]
async fn the_retry_prefers_another_bus() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    let before = fleet.status(passenger).trip.bus_id.clone();
    assert!(before.is_some());
    fleet.lose(passenger).await;
    fleet.wait_out(2 * 60_000).await;
    let after = fleet.status(passenger).trip.bus_id.clone();
    assert!(after.is_some());
    assert_ne!(before, after);
}

#[tokio::test]
async fn a_manual_retry_does_not_use_the_automatic_budget() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 0);
    fleet.lose(passenger).await;
    let reply = fleet.coordinator.retry(&alice(), passenger, false).unwrap();
    assert_eq!(reply.trip_number, 2);
}

#[test]
fn the_manual_trip_ceiling_is_fifty() {
    assert_eq!(MAX_TRIPS, 50);
}

impl Fleet {
    async fn run_past_its_execution_timeout(&self, _job: TicketId) {
        self.tick().await;
        self.tick().await;
        self.wait_out(601_000).await;
        self.tick().await;
    }
}

#[tokio::test]
async fn an_execution_timeout_is_retried_only_when_the_passenger_asked_for_it() {
    let fleet = fleet(quiet());
    let mut asked = request("asked", 2);
    asked.retry_on_timeout = true;
    let asked = fleet
        .coordinator
        .submit(&alice(), &asked)
        .unwrap()
        .ticket_id;
    let plain = fleet.submit("plain", 2);
    fleet.run_past_its_execution_timeout(asked).await;
    let retried = fleet.status(asked);
    assert_eq!(retried.trip.number, 2);
    assert_eq!(retried.state, PassengerState::Queued);
    let left = fleet.status(plain);
    assert_eq!(left.trip.number, 1);
    assert_eq!(left.state, PassengerState::TimedOut);
}

#[tokio::test]
async fn a_start_timeout_requeue_is_not_an_automatic_retry() {
    let fleet = fleet(quiet());
    let mut asked = request("asked", 2);
    asked.retry_on_timeout = true;
    let passenger = fleet
        .coordinator
        .submit(&alice(), &asked)
        .unwrap()
        .ticket_id;
    fleet.tick().await;
    fleet.backend.set_task(
        &service_name("local", passenger, 1),
        TaskState::Starting,
        None,
    );
    fleet.tick().await;
    fleet.wait_out(601_000).await;
    fleet.tick().await;
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(status.trip.number, 2);
    let reason = status.reason.unwrap_or_default();
    assert!(!reason.contains("automatic retry"), "{reason}");
    fleet.lose(passenger).await;
    fleet.wait_out(10 * 60_000).await;
    assert_eq!(fleet.status(passenger).trip.number, 3);
}

#[tokio::test]
async fn a_failed_command_is_never_retried() {
    let rig = rig::rig().await;
    let mut asked = rig::request("failing", &[]);
    asked.retries = 2;
    asked.retry_on_timeout = true;
    let a = rig.start(asked).await;
    rig.report(&a, &a.exited(&rig, 7)).await;
    rig.finish(&a, 7).await;
    rig.clock.advance(10 * 60_000);
    rig.tick().await;
    let status = rig.status(a.passenger);
    assert_eq!(status.state, PassengerState::Failed);
    assert_eq!(status.trip.number, 1);
}

#[tokio::test]
async fn a_retry_says_why_it_exists_in_the_status() {
    let fleet = fleet(quiet());
    let passenger = fleet.submit("a", 2);
    fleet.lose(passenger).await;
    let reason = fleet.status(passenger).reason.unwrap_or_default();
    assert!(
        reason.contains("automatic retry after infrastructure_failed"),
        "{reason}"
    );
}
