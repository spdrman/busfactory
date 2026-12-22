use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::{service_name, PendingReason, TaskState};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::worker::Availability;
use busfactory_devq_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;
const PAST_START_TIMEOUT: u64 = 601_000;
const PAST_QUEUE_TIMEOUT: u64 = 14_401_000;
const PAST_EXECUTION_TIMEOUT: u64 = 4_000_000;

struct Pool {
    config: DevqConfig,
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Option<Arc<Coordinator>>,
}

fn pool(workers: &[&str]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in workers {
        backend.add_worker(
            id,
            ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 * GIB },
        );
    }
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool { config, _dir: dir, clock, backend, coordinator: Some(coordinator) }
}

fn alice() -> Principal {
    Principal { name: "alice".into(), operator: false }
}

impl Pool {
    fn coordinator(&self) -> &Arc<Coordinator> {
        self.coordinator.as_ref().unwrap()
    }

    fn submit(&self) -> JobId {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 3600,
            "idempotency_key": "k",
        }))
        .unwrap();
        self.coordinator().submit(&alice(), &request).unwrap().job_id
    }

    fn status(&self, job: JobId) -> busfactory_devq_core::JobStatus {
        self.coordinator().status(&alice(), job).unwrap()
    }

    fn name(&self, job: JobId) -> String {
        service_name("local", job, self.status(job).attempt.number)
    }

    async fn tick(&self) {
        self.coordinator().reconcile().await.unwrap();
    }

    async fn ticks(&self) {
        for _ in 0..3 {
            self.tick().await;
        }
    }

    async fn restart_after_the_service_was_removed(&mut self, name: &str) {
        self.backend.unstick_removal(name);
        use busfactory_devq_core::backend::Backend;
        self.backend.remove(name).await.unwrap();
        self.coordinator = None;
        self.coordinator = Some(
            Coordinator::open(self.config.clone(), None, self.backend.clone(), self.clock.clone()).unwrap(),
        );
    }
}

#[tokio::test]
async fn a_requeue_decided_before_a_restart_is_finished_after_it() {
    let mut pool = pool(&["w1", "w2"]);
    let job = pool.submit();
    pool.tick().await;
    pool.backend.set_task(&pool.name(job), TaskState::Starting, None);
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Starting);
    let name = pool.name(job);
    pool.backend.stick_removal(&name);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.ticks().await;
    assert_eq!(pool.status(job).attempt.number, 1);
    pool.restart_after_the_service_was_removed(&name).await;
    pool.clock.advance(61_000);
    pool.ticks().await;
    let now = pool.status(job);
    assert_eq!(now.attempt.number, 2, "{:?} {:?}", now.state, now.reason);
    assert_eq!(now.state, JobState::Running);
    assert_eq!(pool.backend.creates(), 2);
}

#[tokio::test]
async fn a_queue_timeout_decided_before_a_restart_is_finished_after_it() {
    let mut pool = pool(&["w1"]);
    let job = pool.submit();
    pool.tick().await;
    pool.backend
        .set_task(&pool.name(job), TaskState::Pending(PendingReason::ImagePull), None);
    pool.tick().await;
    let name = pool.name(job);
    pool.backend.stick_removal(&name);
    pool.clock.advance(PAST_QUEUE_TIMEOUT);
    pool.ticks().await;
    pool.restart_after_the_service_was_removed(&name).await;
    pool.ticks().await;
    let now = pool.status(job);
    assert_eq!(now.state, JobState::TimedOut, "{:?}", now.reason);
}

#[tokio::test]
async fn an_execution_timeout_decided_before_a_restart_is_finished_after_it() {
    let mut pool = pool(&["w1"]);
    let job = pool.submit();
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    let name = pool.name(job);
    pool.backend.stick_removal(&name);
    pool.clock.advance(PAST_EXECUTION_TIMEOUT);
    pool.ticks().await;
    pool.restart_after_the_service_was_removed(&name).await;
    pool.ticks().await;
    let now = pool.status(job);
    assert_eq!(now.state, JobState::TimedOut, "{:?}", now.reason);
}

#[tokio::test]
async fn a_node_that_is_cooling_down_still_cools_after_a_restart() {
    let mut pool = pool(&["w1"]);
    let job = pool.submit();
    pool.tick().await;
    pool.backend.set_task(&pool.name(job), TaskState::Starting, None);
    pool.tick().await;
    let name = pool.name(job);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.ticks().await;
    assert_eq!(pool.status(job).attempt.number, 2);
    assert_eq!(pool.status(job).state, JobState::Queued);
    pool.restart_after_the_service_was_removed(&name).await;
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::Queued);
    assert_eq!(pool.backend.creates(), 1);
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::Running);
}

#[tokio::test]
async fn a_removal_that_was_doubtful_stays_open_after_a_restart_until_the_node_answers() {
    let mut pool = pool(&["w1"]);
    let job = pool.submit();
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    let name = pool.name(job);
    pool.backend.stick_removal(&name);
    pool.clock.advance(PAST_EXECUTION_TIMEOUT);
    pool.ticks().await;
    pool.backend.set_availability("w1", Availability::Down);
    pool.restart_after_the_service_was_removed(&name).await;
    pool.ticks().await;
    let waiting = pool.status(job);
    assert!(!waiting.state.is_settled(), "{:?} {:?}", waiting.state, waiting.reason);
    pool.backend.set_availability("w1", Availability::Ready);
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::TimedOut);
}
