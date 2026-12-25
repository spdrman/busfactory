use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState};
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
        let before = if running {
            PassengerState::Running
        } else {
            PassengerState::Starting
        };
        assert_eq!(self.state(passenger), before);
        self.backend.stick_removal(&self.name(passenger));
        self.coordinator.cancel(&alice(), passenger).unwrap();
        self.tick().await;
        assert_eq!(self.state(passenger), PassengerState::CancelRequested);
        passenger
    }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_cancel_whose_stop_never_confirms_settles_as_cancelled_when_nothing_started() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", false).await;
    fleet.clock.advance(600_000);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Cancelled);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.state(passenger), PassengerState::Cancelled);
}

#[tokio::test]
async fn a_cancel_whose_stop_is_not_confirmed_keeps_that_reason_on_the_passenger_674() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", false).await;
    fleet.tick().await;
    let status = fleet.coordinator.status(&alice(), passenger).unwrap();
    assert_eq!(status.state, PassengerState::CancelRequested);
    let reason = status.reason.expect("a reason");
    assert!(reason.contains("not confirmed"), "{reason}");
}

#[tokio::test]
async fn a_cancel_whose_stop_never_confirms_settles_as_unknown_when_the_command_started() {
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", true).await;
    fleet.clock.advance(600_000);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn a_stuck_removal_warns_once_not_on_every_pass() {
    static CAPTURED: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    let captured = CAPTURED.get_or_init(|| {
        let captured = Captured::default();
        let sink = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        captured
    });
    let fleet = fleet();
    let passenger = fleet.stuck_cancel("a", false).await;
    fleet.clock.advance(121_000);
    for _ in 0..6 {
        fleet.tick().await;
    }
    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let warnings = log
        .lines()
        .filter(|l| l.contains(&fleet.name(passenger)) && l.contains("not confirmed stopped"))
        .count();
    assert_eq!(warnings, 1, "{log}");
}

#[tokio::test]
async fn buses_answer_from_the_last_pass_while_the_backend_is_stalled() {
    let fleet = fleet();
    fleet.tick().await;
    fleet.backend.set_stalled(true);
    let answer = tokio::time::timeout(Duration::from_secs(1), fleet.coordinator.buses())
        .await
        .expect("the buses call waited for the stalled backend");
    assert_eq!(answer.buses.len(), 1);
}
