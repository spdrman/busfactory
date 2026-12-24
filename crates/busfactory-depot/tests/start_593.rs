use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;
const PAST_START_TIMEOUT: u64 = 601_000;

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

fn pool(workers: &[&str]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in workers {
        backend.add_worker(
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
        "execution_timeout_seconds": 3600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Pool {
    fn submit(&self, key: &str) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key))
            .unwrap()
            .job_id
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    fn name(&self, job: JobId) -> String {
        service_name("local", job, self.status(job).attempt.number)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn start_that_never_happens(&self, key: &str) -> JobId {
        let job = self.submit(key);
        self.tick().await;
        self.backend
            .set_task(&self.name(job), TaskState::Starting, None);
        self.tick().await;
        assert_eq!(self.status(job).state, JobState::Starting);
        job
    }
}

#[tokio::test]
async fn a_job_that_does_not_start_in_time_goes_back_in_the_queue_and_lands_elsewhere() {
    let pool = pool(&["w1", "w2"]);
    let job = pool.start_that_never_happens("a").await;
    let first = pool.status(job);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.tick().await;
    pool.tick().await;
    let now = pool.status(job);
    assert_eq!(now.attempt.number, 2);
    assert_eq!(now.state, JobState::Running);
    assert_ne!(now.attempt.worker_id, first.attempt.worker_id);
    assert_eq!(pool.backend.creates(), 2);
    assert!(!pool.backend.has_service(&service_name("local", job, 1)));
}

#[tokio::test]
async fn nothing_is_made_again_until_the_old_service_is_confirmed_gone() {
    let pool = pool(&["w1", "w2"]);
    let job = pool.start_that_never_happens("a").await;
    pool.backend.stick_removal(&pool.name(job));
    pool.clock.advance(PAST_START_TIMEOUT);
    for _ in 0..3 {
        pool.tick().await;
    }
    assert_eq!(pool.backend.creates(), 1);
    assert_eq!(pool.status(job).attempt.number, 1);
    pool.backend.unstick_removal(&service_name("local", job, 1));
    pool.clock.advance(61_000);
    for _ in 0..3 {
        pool.tick().await;
    }
    assert_eq!(pool.status(job).attempt.number, 2);
    assert_eq!(pool.backend.creates(), 2);
}

#[tokio::test]
async fn the_node_that_did_not_start_it_cools_down() {
    let pool = pool(&["w1"]);
    let job = pool.start_that_never_happens("a").await;
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.status(job).attempt.number, 2);
    assert_eq!(pool.status(job).state, JobState::Queued);
    assert_eq!(pool.backend.creates(), 1);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    assert_eq!(pool.backend.creates(), 2);
}

#[tokio::test]
async fn a_job_that_keeps_not_starting_stops_after_three_attempts() {
    let pool = pool(&["w1"]);
    let job = pool.start_that_never_happens("a").await;
    for round in 0..5 {
        pool.clock.advance(PAST_START_TIMEOUT);
        pool.tick().await;
        pool.tick().await;
        pool.clock.advance(PAST_START_TIMEOUT);
        pool.tick().await;
        let status = pool.status(job);
        if status.state.is_terminal() {
            break;
        }
        assert!(round < 4, "{:?}", status.state);
        pool.backend
            .set_task(&pool.name(job), TaskState::Starting, None);
        pool.tick().await;
    }
    let status = pool.status(job);
    assert_eq!(status.state, JobState::TimedOut);
    assert_eq!(status.attempt.number, 3);
    assert_eq!(pool.backend.creates(), 3);
}

#[tokio::test]
async fn a_running_job_is_not_a_start_timeout() {
    let pool = pool(&["w1", "w2"]);
    let job = pool.submit("a");
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    assert_eq!(pool.status(job).attempt.number, 1);
}

#[tokio::test]
async fn a_starting_job_says_what_the_engine_is_doing() {
    let pool = pool(&["w1"]);
    let job = pool.start_that_never_happens("a").await;
    let reason = pool.status(job).reason.unwrap_or_default();
    assert!(reason.contains("starting"), "{reason:?}");
}
