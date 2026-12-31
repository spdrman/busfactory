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
const STOP_GRACE_MS: u64 = 120_000;

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn rig() -> Rig {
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Rig {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn request() -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"], "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600, "idempotency_key": "k1",
    }))
    .unwrap()
}

impl Rig {
    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn pass_after(&self, ms: u64) {
        self.clock.advance(ms);
        self.tick().await;
    }

    async fn finish_with_a_lingering_stop(&self) -> (TicketId, String) {
        let passenger = self
            .coordinator
            .submit(&alice(), &request())
            .unwrap()
            .ticket_id;
        self.tick().await;
        let service = service_name("local", passenger, 1);
        self.backend.stick_removal(&service);
        self.backend.finish(&service, 0);
        self.tick().await;
        (passenger, service)
    }

    fn answers(&self, kind: &str, passenger: TicketId) -> Vec<String> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .iter()
            .filter(|e| e.kind == kind && e.subject == passenger.to_string())
            .map(|e| e.detail["answer"].as_str().unwrap_or("").to_string())
            .collect()
    }

    fn rows(&self, kind: &str, passenger: TicketId) -> usize {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .iter()
            .filter(|e| e.kind == kind && e.subject == passenger.to_string())
            .count()
    }
}

#[tokio::test]
async fn issue_953_a_stop_that_lingers_once_and_then_goes_writes_one_job_stop_ok() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_lingering_stop().await;
    rig.backend.unstick_removal(&service);
    rig.pass_after(2_000).await;
    assert!(!rig.backend.has_service(&service));
    assert_eq!(rig.rows("job_launch", passenger), 1);
    assert_eq!(rig.answers("job_stop", passenger), vec!["ok".to_string()]);
}

#[tokio::test]
async fn issue_953_a_stop_still_lingering_inside_the_grace_writes_no_job_stop() {
    let rig = rig();
    let (passenger, _) = rig.finish_with_a_lingering_stop().await;
    for _ in 0..4 {
        rig.pass_after(STOP_GRACE_MS / 5).await;
        assert_eq!(rig.rows("job_stop", passenger), 0);
    }
}

#[tokio::test]
async fn issue_953_a_stop_that_stays_stuck_past_the_grace_writes_one_unproven_row() {
    let rig = rig();
    let (passenger, _) = rig.finish_with_a_lingering_stop().await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    rig.pass_after(1_000).await;
    rig.pass_after(61_000).await;
    rig.pass_after(61_000).await;
    assert_eq!(
        rig.answers("job_stop", passenger),
        vec!["unproven".to_string()]
    );
}

#[tokio::test]
async fn issue_953_a_forced_settle_writes_one_unproven_row_and_no_ok() {
    let rig = rig();
    let passenger = rig
        .coordinator
        .submit(&alice(), &request())
        .unwrap()
        .ticket_id;
    rig.tick().await;
    let service = service_name("local", passenger, 1);
    rig.backend.stick_removal(&service);
    rig.backend.set_task(&service, TaskState::Orphaned, None);
    rig.backend.set_availability("w1", Availability::Down);
    rig.tick().await;
    assert_eq!(
        rig.coordinator.status(&alice(), passenger).unwrap().state,
        PassengerState::OutcomeUnknown
    );
    rig.coordinator
        .cancel_force(&alice(), passenger)
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(
        rig.answers("job_stop", passenger),
        vec!["unproven".to_string()]
    );
}
