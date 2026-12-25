use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool() -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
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
    Pool {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str) -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Pool {
    fn submit(&self, key: &str) -> JobId {
        self.coordinator.submit(&alice(), &request(key)).unwrap().job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    fn name(&self, job: JobId) -> String {
        service_name("local", job, 1)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn stuck_cancel(&self, key: &str, running: bool) -> JobId {
        let job = self.submit(key);
        self.tick().await;
        if !running {
            self.backend
                .set_task(&self.name(job), TaskState::Starting, None);
        }
        self.tick().await;
        let before = if running {
            JobState::Running
        } else {
            JobState::Starting
        };
        assert_eq!(self.state(job), before);
        self.backend.stick_removal(&self.name(job));
        self.coordinator.cancel(&alice(), job).unwrap();
        self.tick().await;
        assert_eq!(self.state(job), JobState::CancelRequested);
        job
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
    let pool = pool();
    let job = pool.stuck_cancel("a", false).await;
    pool.clock.advance(600_000);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Cancelled);
    for _ in 0..3 {
        pool.tick().await;
    }
    assert_eq!(pool.state(job), JobState::Cancelled);
}

#[tokio::test]
async fn a_cancel_whose_stop_is_not_confirmed_keeps_that_reason_on_the_job_674() {
    let pool = pool();
    let job = pool.stuck_cancel("a", false).await;
    pool.tick().await;
    let status = pool.coordinator.status(&alice(), job).unwrap();
    assert_eq!(status.state, JobState::CancelRequested);
    let reason = status.reason.expect("a reason");
    assert!(reason.contains("not confirmed"), "{reason}");
}

#[tokio::test]
async fn a_cancel_whose_stop_never_confirms_settles_as_unknown_when_the_command_started() {
    let pool = pool();
    let job = pool.stuck_cancel("a", true).await;
    pool.clock.advance(600_000);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::OutcomeUnknown);
    for _ in 0..3 {
        pool.tick().await;
    }
    assert_eq!(pool.state(job), JobState::OutcomeUnknown);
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
    let pool = pool();
    let job = pool.stuck_cancel("a", false).await;
    pool.clock.advance(121_000);
    for _ in 0..6 {
        pool.tick().await;
    }
    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let warnings = log
        .lines()
        .filter(|l| l.contains(&pool.name(job)) && l.contains("not confirmed stopped"))
        .count();
    assert_eq!(warnings, 1, "{log}");
}

#[tokio::test]
async fn workers_answer_from_the_last_pass_while_the_backend_is_stalled() {
    let pool = pool();
    pool.tick().await;
    pool.backend.set_stalled(true);
    let answer = tokio::time::timeout(Duration::from_secs(1), pool.coordinator.workers())
        .await
        .expect("the workers call waited for the stalled backend");
    assert_eq!(answer.workers.len(), 1);
}
