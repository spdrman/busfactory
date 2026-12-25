use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_warnings() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

fn warnings_about_removals() -> usize {
    CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains("could not remove a finished service"))
            .count()
    })
}

const GIB: u64 = 1 << 30;
const STOP_GRACE_MS: u64 = 120_000;

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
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

    async fn finish_with_a_stuck_removal(&self, exit: i32) -> (TicketId, String) {
        let passenger = self
            .coordinator
            .submit(&alice(), &request())
            .unwrap()
            .ticket_id;
        self.tick().await;
        let service = service_name("local", passenger, 1);
        self.backend.stick_removal(&service);
        self.backend.finish(&service, exit);
        self.tick().await;
        (passenger, service)
    }

    async fn pass_after(&self, ms: u64) {
        self.clock.advance(ms);
        self.tick().await;
    }

    fn reason(&self, passenger: TicketId) -> Option<String> {
        self.coordinator.status(&alice(), passenger).unwrap().reason
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }
}

#[tokio::test]
async fn issue_736_the_first_failed_removal_leaves_the_passenger_without_a_stamp() {
    let rig = rig();
    let (passenger, _) = rig.finish_with_a_stuck_removal(0).await;
    assert_eq!(rig.state(passenger), PassengerState::Succeeded);
    assert_eq!(rig.reason(passenger), None);
}

#[tokio::test]
async fn issue_736_a_removal_that_goes_on_the_second_try_never_stamps_the_passenger() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.backend.unstick_removal(&service);
    rig.pass_after(2_000).await;
    assert!(!rig.backend.has_service(&service));
    assert_eq!(rig.state(passenger), PassengerState::Succeeded);
    assert_eq!(rig.reason(passenger), None);
}

#[tokio::test]
async fn issue_736_a_removal_still_pending_inside_the_grace_stays_unstamped() {
    let rig = rig();
    let (passenger, _) = rig.finish_with_a_stuck_removal(0).await;
    for _ in 0..4 {
        rig.pass_after(STOP_GRACE_MS / 5).await;
        assert_eq!(rig.reason(passenger), None);
    }
}

#[tokio::test]
async fn issue_736_a_removal_that_never_goes_is_stamped_once_the_grace_has_passed() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    rig.pass_after(1_000).await;
    let reason = rig.reason(passenger).expect("a stamp after the grace");
    assert!(
        reason.contains("check bus w1 for a leftover container of"),
        "{reason}"
    );
    assert!(reason.contains(&service), "{reason}");
    assert_eq!(rig.state(passenger), PassengerState::Succeeded);
}

#[tokio::test]
async fn issue_736_the_stamp_is_cleared_when_the_removal_finally_goes() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    rig.pass_after(1_000).await;
    assert!(rig.reason(passenger).is_some());
    rig.backend.unstick_removal(&service);
    rig.pass_after(61_000).await;
    assert!(!rig.backend.has_service(&service));
    assert_eq!(rig.reason(passenger), None);
    assert_eq!(rig.state(passenger), PassengerState::Succeeded);
}

#[tokio::test]
async fn issue_736_a_failed_passenger_keeps_its_own_reason_through_a_stuck_removal() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(3).await;
    let own = rig.reason(passenger);
    assert_eq!(rig.state(passenger), PassengerState::Failed);
    rig.pass_after(STOP_GRACE_MS + 2_000).await;
    rig.backend.unstick_removal(&service);
    rig.pass_after(61_000).await;
    assert_eq!(rig.reason(passenger), own);
}

#[tokio::test]
async fn issue_736_a_removal_that_goes_on_the_second_try_is_never_counted_as_stuck() {
    let rig = rig();
    let (_, service) = rig.finish_with_a_stuck_removal(0).await;
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
    rig.backend.unstick_removal(&service);
    rig.pass_after(2_000).await;
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
}

#[tokio::test]
async fn issue_736_a_removal_still_pending_inside_the_grace_is_not_counted() {
    let rig = rig();
    rig.finish_with_a_stuck_removal(0).await;
    for _ in 0..4 {
        rig.pass_after(STOP_GRACE_MS / 5).await;
        assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
    }
}

#[tokio::test]
async fn issue_736_a_removal_past_the_grace_counts_once_however_many_passes_look_at_it() {
    let rig = rig();
    rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    for _ in 0..5 {
        rig.pass_after(1_000).await;
        assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 1);
    }
}

#[tokio::test]
async fn issue_736_a_counted_removal_drops_out_when_it_goes_through() {
    let rig = rig();
    let (_, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 1);
    rig.backend.unstick_removal(&service);
    rig.pass_after(61_000).await;
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
}

#[tokio::test]
async fn issue_736_a_service_swarm_drops_by_itself_is_never_counted_as_stuck() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.backend.lose_service(&service);
    rig.pass_after(2_000).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
    assert_eq!(rig.reason(passenger), None);
}

#[tokio::test]
async fn issue_736_the_stamp_and_the_count_go_when_swarm_drops_a_stuck_service_by_itself() {
    let rig = rig();
    let (passenger, service) = rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    rig.pass_after(1_000).await;
    assert!(rig.reason(passenger).is_some());
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 1);
    rig.backend.lose_service(&service);
    rig.pass_after(61_000).await;
    assert_eq!(rig.reason(passenger), None);
    assert_eq!(rig.coordinator.fleet_status().await.stuck_removals, 0);
}

#[tokio::test]
async fn issue_736_a_removal_is_warned_about_once_and_only_past_the_grace() {
    capture_warnings();
    let rig = rig();
    rig.finish_with_a_stuck_removal(0).await;
    rig.pass_after(2_000).await;
    assert_eq!(warnings_about_removals(), 0);
    rig.pass_after(STOP_GRACE_MS + 1_000).await;
    rig.pass_after(1_000).await;
    rig.pass_after(61_000).await;
    assert_eq!(warnings_about_removals(), 1);
}
