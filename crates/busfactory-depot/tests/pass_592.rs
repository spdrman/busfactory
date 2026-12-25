use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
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
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(cpus: u64) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: 64 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.pass_budget_ms = 600_000;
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

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, 1)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }
}

thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_debug_logs() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

#[tokio::test]
async fn a_pass_asks_the_manager_a_fixed_number_of_times_however_many_passengers_there_are() {
    let fleet = fleet(32);
    let passengers: Vec<TicketId> = (0..12).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.tick().await;
    fleet.tick().await;
    assert!(passengers
        .iter()
        .all(|j| fleet.state(*j) == PassengerState::Running));
    let before = fleet.backend.api_calls();
    fleet.tick().await;
    assert!(
        fleet.backend.api_calls() - before <= 2,
        "{} calls in one pass",
        fleet.backend.api_calls() - before
    );
}

#[tokio::test]
async fn a_stuck_removal_is_tried_again_after_a_growing_pause_not_on_every_pass() {
    let fleet = fleet(4);
    let passenger = fleet.submit("a");
    fleet.tick().await;
    fleet.tick().await;
    fleet.backend.stick_removal(&fleet.name(passenger));
    fleet.coordinator.cancel(&alice(), passenger).unwrap();
    for _ in 0..8 {
        fleet.tick().await;
    }
    assert_eq!(fleet.backend.removals(), 1);
    fleet.clock.advance(1_000);
    fleet.tick().await;
    assert_eq!(fleet.backend.removals(), 2);
    fleet.clock.advance(1_999);
    fleet.tick().await;
    assert_eq!(fleet.backend.removals(), 2);
    fleet.clock.advance(1);
    fleet.tick().await;
    assert_eq!(fleet.backend.removals(), 3);
}

#[tokio::test(start_paused = true)]
async fn an_idle_fleet_is_looked_at_rarely_and_a_busy_one_every_second() {
    let fleet = fleet(4);
    let coordinator = fleet.coordinator.clone();
    let looping = tokio::spawn(async move { coordinator.run().await });
    for _ in 0..60 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    let idle = fleet.backend.api_calls();
    assert!(idle < 40, "{idle} calls in a minute with nothing to do");
    let passenger = fleet.submit("a");
    assert_ne!(fleet.state(passenger), PassengerState::Succeeded);
    let before = fleet.backend.api_calls();
    for _ in 0..60 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    let busy = fleet.backend.api_calls() - before;
    assert!(
        busy >= 100,
        "{busy} calls in a minute with a passenger running"
    );
    looping.abort();
}

#[tokio::test]
async fn each_pass_logs_how_long_it_took_and_how_many_calls_it_made() {
    let fleet = fleet(4);
    capture_debug_logs();
    fleet.tick().await;
    let log = CAPTURED.with(|log| String::from_utf8(log.borrow().clone()).unwrap());
    assert!(
        log.contains("duration_ms") && log.contains("backend_calls"),
        "{log}"
    );
}
