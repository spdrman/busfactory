use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, TaskState, MAX_ATTEMPTS};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, Limits};
use busfactory_depot_core::fake::FakeBackend;
#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::{ErrorCode, JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    config: DepotConfig,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    _dir: tempfile::TempDir,
}

fn pool(limits: serde_json::Value) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in ["w1", "w2"] {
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
    Pool {
        config,
        clock,
        backend,
        coordinator,
        _dir: dir,
    }
}

fn request(key: &str, retries: u32) -> JobRequest {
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

impl Pool {
    fn submit(&self, key: &str, retries: u32) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, retries))
            .unwrap()
            .job_id
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    async fn lose(&self, job: JobId) {
        self.tick().await;
        let number = self.status(job).attempt.number;
        self.backend
            .set_task(&service_name("local", job, number), TaskState::Rejected, None);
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
    let pool = pool(quiet());
    let job = pool.submit("a", 2);
    pool.lose(job).await;
    let status = pool.status(job);
    assert_eq!(status.attempt.number, 2);
    assert_eq!(status.state, JobState::Queued);
    pool.wait_out(5_000).await;
    assert_eq!(pool.status(job).state, JobState::Queued);
    pool.wait_out(60_000).await;
    assert_ne!(pool.status(job).state, JobState::Queued);
}

#[tokio::test]
async fn the_budget_is_never_exceeded_even_across_restarts() {
    let pool = pool(quiet());
    let job = pool.submit("a", 2);
    pool.lose(job).await;
    pool.wait_out(10 * 60_000).await;
    drop(pool.coordinator);
    let coordinator = Coordinator::open(
        pool.config.clone(),
        None,
        pool.backend.clone(),
        pool.clock.clone(),
    )
    .unwrap();
    let pool = Pool {
        coordinator,
        ..pool
    };
    pool.lose(job).await;
    assert_eq!(pool.status(job).attempt.number, 3);
    pool.wait_out(10 * 60_000).await;
    pool.lose(job).await;
    pool.wait_out(10 * 60_000).await;
    let status = pool.status(job);
    assert_eq!(status.attempt.number, 3);
    assert_eq!(status.state, JobState::InfrastructureFailed);
}

#[tokio::test]
async fn a_job_that_asked_for_nothing_is_never_retried() {
    let pool = pool(quiet());
    let job = pool.submit("a", 0);
    pool.lose(job).await;
    pool.wait_out(10 * 60_000).await;
    let status = pool.status(job);
    assert_eq!(status.attempt.number, 1);
    assert_eq!(status.state, JobState::InfrastructureFailed);
}

#[tokio::test]
async fn an_unknown_outcome_and_a_cancel_are_never_retried() {
    let pool = pool(quiet());
    let lost = pool.submit("lost", 2);
    pool.tick().await;
    pool.backend
        .set_task(&service_name("local", lost, 1), TaskState::Orphaned, None);
    pool.tick().await;
    pool.wait_out(10 * 60_000).await;
    assert_eq!(pool.status(lost).state, JobState::OutcomeUnknown);
    assert_eq!(pool.status(lost).attempt.number, 1);

    let cancelled = pool.submit("cancelled", 2);
    pool.tick().await;
    pool.coordinator.cancel(&alice(), cancelled).unwrap();
    pool.tick().await;
    pool.wait_out(10 * 60_000).await;
    assert_eq!(pool.status(cancelled).attempt.number, 1);
}

#[tokio::test]
async fn a_request_over_the_ceiling_is_refused_not_clamped() {
    let pool = pool(quiet());
    let refused = pool
        .coordinator
        .submit(&alice(), &request("a", 3))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(refused.message.contains("max_auto_retries"), "{}", refused.message);
    assert!(pool.coordinator.submit(&alice(), &request("b", 2)).is_ok());
}

#[tokio::test]
async fn the_hourly_brake_holds_retries_as_queued_with_the_reason() {
    let pool = pool(serde_json::json!({"max_auto_retries_per_hour": 1}));
    let first = pool.submit("a", 2);
    let second = pool.submit("b", 2);
    pool.tick().await;
    for job in [first, second] {
        pool.backend.set_task(
            &service_name("local", job, 1),
            TaskState::Rejected,
            None,
        );
    }
    pool.tick().await;
    pool.wait_out(2 * 60_000).await;
    assert_ne!(pool.status(first).state, JobState::Queued);
    let held = pool.status(second);
    assert_eq!(held.attempt.number, 2);
    assert_eq!(held.state, JobState::Queued);
    assert!(
        held.reason.unwrap_or_default().contains("retr"),
        "the held retry says why"
    );
    pool.wait_out(61 * 60_000).await;
    assert_ne!(pool.status(second).state, JobState::Queued);
}

#[tokio::test]
async fn the_retry_prefers_another_node() {
    let pool = pool(quiet());
    let job = pool.submit("a", 1);
    pool.tick().await;
    let before = pool.status(job).attempt.worker_id.clone();
    assert!(before.is_some());
    pool.lose(job).await;
    pool.wait_out(2 * 60_000).await;
    let after = pool.status(job).attempt.worker_id.clone();
    assert!(after.is_some());
    assert_ne!(before, after);
}

#[tokio::test]
async fn a_manual_retry_does_not_use_the_automatic_budget() {
    let pool = pool(quiet());
    let job = pool.submit("a", 0);
    pool.lose(job).await;
    let reply = pool.coordinator.retry(&alice(), job, false).unwrap();
    assert_eq!(reply.attempt_number, 2);
}

#[test]
fn the_manual_attempt_ceiling_is_fifty() {
    assert_eq!(MAX_ATTEMPTS, 50);
}

impl Pool {
    async fn run_past_its_execution_timeout(&self, _job: JobId) {
        self.tick().await;
        self.tick().await;
        self.wait_out(601_000).await;
        self.tick().await;
    }
}

#[tokio::test]
async fn an_execution_timeout_is_retried_only_when_the_job_asked_for_it() {
    let pool = pool(quiet());
    let mut asked = request("asked", 2);
    asked.retry_on_timeout = true;
    let asked = pool.coordinator.submit(&alice(), &asked).unwrap().job_id;
    let plain = pool.submit("plain", 2);
    pool.run_past_its_execution_timeout(asked).await;
    let retried = pool.status(asked);
    assert_eq!(retried.attempt.number, 2);
    assert_eq!(retried.state, JobState::Queued);
    let left = pool.status(plain);
    assert_eq!(left.attempt.number, 1);
    assert_eq!(left.state, JobState::TimedOut);
}

#[tokio::test]
async fn a_start_timeout_requeue_is_not_an_automatic_retry() {
    let pool = pool(quiet());
    let mut asked = request("asked", 2);
    asked.retry_on_timeout = true;
    let job = pool.coordinator.submit(&alice(), &asked).unwrap().job_id;
    pool.tick().await;
    pool.backend
        .set_task(&service_name("local", job, 1), TaskState::Starting, None);
    pool.tick().await;
    pool.wait_out(601_000).await;
    pool.tick().await;
    pool.tick().await;
    let status = pool.status(job);
    assert_eq!(status.attempt.number, 2);
    let reason = status.reason.unwrap_or_default();
    assert!(!reason.contains("automatic retry"), "{reason}");
    pool.lose(job).await;
    pool.wait_out(10 * 60_000).await;
    assert_eq!(pool.status(job).attempt.number, 3);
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
    let status = rig.status(a.job);
    assert_eq!(status.state, JobState::Failed);
    assert_eq!(status.attempt.number, 1);
}

#[tokio::test]
async fn a_retry_says_why_it_exists_in_the_status() {
    let pool = pool(quiet());
    let job = pool.submit("a", 2);
    pool.lose(job).await;
    let reason = pool.status(job).reason.unwrap_or_default();
    assert!(reason.contains("automatic retry after infrastructure_failed"), "{reason}");
}
