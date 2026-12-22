use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::{service_name, TaskState, MAX_ATTEMPTS};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{ErrorCode, JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;
const SECOND: u64 = 1000;
const HOUR: u64 = 3600 * SECOND;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    dir: tempfile::TempDir,
    config: DevqConfig,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Option<Arc<Coordinator>>,
}

fn pool(change: impl FnOnce(&mut DevqConfig)) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, cpus, gib) in [("w1", 2, 4), ("w2", 8, 16)] {
        backend.add_worker(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: gib * GIB,
            },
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
    change(&mut config);
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool {
        dir,
        config,
        clock,
        backend,
        coordinator: Some(coordinator),
    }
}

fn request(key: &str, retries: u32) -> JobRequest {
    let mut request: JobRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap();
    request.retries = retries;
    request
}

impl Pool {
    fn coordinator(&self) -> &Arc<Coordinator> {
        self.coordinator.as_ref().unwrap()
    }

    fn restart(&mut self) {
        self.coordinator = None;
        self.coordinator = Some(
            Coordinator::open(
                self.config.clone(),
                None,
                self.backend.clone(),
                self.clock.clone(),
            )
            .unwrap(),
        );
    }

    fn submit(&self, request: &JobRequest) -> JobId {
        self.coordinator()
            .submit(&alice(), request)
            .unwrap()
            .job_id
    }

    fn status(&self, job: JobId) -> busfactory_devq_core::JobStatus {
        self.coordinator().status(&alice(), job).unwrap()
    }

    fn state(&self, job: JobId) -> JobState {
        self.status(job).state
    }

    fn number(&self, job: JobId) -> u32 {
        self.status(job).attempt.number
    }

    fn name(&self, job: JobId) -> String {
        service_name("local", job, self.number(job))
    }

    async fn tick(&self) {
        self.coordinator().reconcile().await.unwrap();
    }

    async fn after(&self, ms: u64) {
        self.clock.advance(ms);
        self.tick().await;
    }

    async fn placed(&self, job: JobId) {
        self.tick().await;
        self.tick().await;
        assert_eq!(self.state(job), JobState::Running, "{:?}", self.status(job));
    }

    async fn lose_to_the_infrastructure(&self, job: JobId) {
        self.backend
            .set_task(&self.name(job), TaskState::Rejected, None);
        self.tick().await;
    }
}

#[tokio::test]
async fn a_job_that_asked_for_retries_is_retried_with_a_growing_delay_and_then_stops_662() {
    let pool = pool(|_| {});
    let job = pool.submit(&request("a", 2));
    pool.placed(job).await;
    pool.lose_to_the_infrastructure(job).await;
    assert_eq!((pool.number(job), pool.state(job)), (2, JobState::Queued));

    pool.after(29 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Queued, "30 s have not passed");
    pool.after(7 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Submitted, "30 s plus at most 20% jitter");

    pool.lose_to_the_infrastructure(job).await;
    assert_eq!((pool.number(job), pool.state(job)), (3, JobState::Queued));
    pool.after(59 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Queued, "60 s have not passed");
    pool.after(13 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Submitted, "60 s plus at most 20% jitter");

    pool.lose_to_the_infrastructure(job).await;
    pool.after(HOUR).await;
    assert_eq!((pool.number(job), pool.state(job)), (3, JobState::InfrastructureFailed));
}

#[tokio::test]
async fn the_cap_is_never_exceeded_across_coordinator_restarts_662() {
    let mut pool = pool(|_| {});
    let job = pool.submit(&request("a", 2));
    pool.placed(job).await;
    pool.lose_to_the_infrastructure(job).await;
    pool.restart();
    pool.after(HOUR).await;
    assert_eq!((pool.number(job), pool.state(job)), (2, JobState::Submitted));
    pool.lose_to_the_infrastructure(job).await;
    pool.restart();
    pool.after(HOUR).await;
    assert_eq!((pool.number(job), pool.state(job)), (3, JobState::Submitted));
    pool.lose_to_the_infrastructure(job).await;
    for _ in 0..3 {
        pool.restart();
        pool.after(HOUR).await;
    }
    assert_eq!((pool.number(job), pool.state(job)), (3, JobState::InfrastructureFailed));
}

#[tokio::test]
async fn a_job_that_did_not_ask_is_never_retried_662() {
    let pool = pool(|_| {});
    let job = pool.submit(&request("a", 0));
    pool.placed(job).await;
    pool.lose_to_the_infrastructure(job).await;
    pool.after(HOUR).await;
    assert_eq!((pool.number(job), pool.state(job)), (1, JobState::InfrastructureFailed));
}

#[tokio::test]
async fn an_unknown_outcome_a_failed_command_and_a_cancel_are_never_retried_662() {
    let pool = pool(|_| {});
    let unknown = pool.submit(&request("unknown", 2));
    let failed = pool.submit(&request("failed", 2));
    let cancelled = pool.submit(&request("cancelled", 2));
    pool.tick().await;
    pool.tick().await;
    pool.backend
        .set_task(&pool.name(unknown), TaskState::Orphaned, None);
    pool.backend.finish(&pool.name(failed), 1);
    pool.coordinator().cancel(&alice(), cancelled).unwrap();
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.state(unknown), JobState::OutcomeUnknown);
    assert_eq!(pool.state(failed), JobState::Failed);
    assert_eq!(pool.state(cancelled), JobState::Cancelled);
    pool.after(HOUR).await;
    pool.after(HOUR).await;
    for job in [unknown, failed, cancelled] {
        assert_eq!(pool.number(job), 1, "{:?}", pool.status(job));
    }
}

#[tokio::test]
async fn a_timeout_is_retried_only_when_the_job_says_so_662() {
    let pool = pool(|_| {});
    let mut asked = request("asked", 1);
    asked.retry_timed_out = true;
    let asked = pool.submit(&asked);
    let silent = pool.submit(&request("silent", 1));
    pool.tick().await;
    pool.tick().await;
    for job in [asked, silent] {
        pool.backend.set_task(&pool.name(job), TaskState::Running, None);
    }
    pool.tick().await;
    pool.after(24 * HOUR).await;
    assert_eq!(pool.state(silent), JobState::TimedOut);
    assert_eq!(pool.number(silent), 1);
    assert_eq!(pool.number(asked), 2);
}

#[tokio::test]
async fn the_hourly_brake_holds_retries_queued_with_the_reason_and_then_lets_go_662() {
    let pool = pool(|c| c.limits.max_auto_retries_per_hour = 2);
    let jobs: Vec<JobId> = ["a", "b", "c"]
        .iter()
        .map(|k| pool.submit(&request(k, 1)))
        .collect();
    pool.tick().await;
    pool.tick().await;
    for job in &jobs {
        pool.backend
            .set_task(&pool.name(*job), TaskState::Rejected, None);
    }
    pool.tick().await;
    pool.after(40 * SECOND).await;
    let held: Vec<JobId> = jobs
        .iter()
        .copied()
        .filter(|j| pool.state(*j) == JobState::Queued)
        .collect();
    assert_eq!(held.len(), 1, "two retries went, the third waits");
    let reason = pool.status(held[0]).reason.unwrap();
    assert!(reason.contains("max_auto_retries_per_hour"), "{reason}");
    pool.after(HOUR + SECOND).await;
    assert_eq!(pool.state(held[0]), JobState::Submitted);
}

#[tokio::test]
async fn a_retry_prefers_another_node_than_the_one_that_just_failed_662() {
    let pool = pool(|_| {});
    let job = pool.submit(&request("a", 1));
    pool.placed(job).await;
    let first = pool.status(job).attempt.worker_id.unwrap();
    pool.lose_to_the_infrastructure(job).await;
    pool.after(40 * SECOND).await;
    let second = pool.status(job).attempt.worker_id.unwrap();
    assert_eq!(pool.number(job), 2);
    assert_ne!(first, second);
}

#[tokio::test]
async fn a_retry_goes_back_to_the_same_node_when_it_is_the_only_one_662() {
    let pool = pool(|_| {});
    pool.backend.remove_worker("w2");
    let job = pool.submit(&request("a", 1));
    pool.placed(job).await;
    pool.lose_to_the_infrastructure(job).await;
    pool.after(40 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Submitted);
}

#[tokio::test]
async fn a_manual_retry_does_not_use_the_automatic_budget_and_the_status_says_where_it_is_662() {
    let pool = pool(|_| {});
    let job = pool.submit(&request("a", 1));
    pool.placed(job).await;
    pool.lose_to_the_infrastructure(job).await;
    let note = pool.status(job).retry.unwrap();
    assert!(note.contains("attempt 2 of 2"), "{note}");
    assert!(note.contains("infrastructure_failed"), "{note}");
    pool.after(40 * SECOND).await;
    pool.lose_to_the_infrastructure(job).await;
    assert_eq!((pool.number(job), pool.state(job)), (2, JobState::InfrastructureFailed));
    let reply = pool.coordinator().retry(&alice(), job, false).unwrap();
    assert_eq!(reply.attempt_number, 3);
    pool.after(40 * SECOND).await;
    assert_eq!(pool.state(job), JobState::Submitted);
    pool.lose_to_the_infrastructure(job).await;
    pool.after(HOUR).await;
    assert_eq!((pool.number(job), pool.state(job)), (3, JobState::InfrastructureFailed));
}

#[tokio::test]
async fn a_request_over_the_ceiling_is_refused_with_the_limit_named_662() {
    let pool = pool(|_| {});
    let refused = pool
        .coordinator()
        .submit(&alice(), &request("a", 3))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(refused.message.contains("limits.max_auto_retries"), "{}", refused.message);
    assert!(pool.coordinator().submit(&alice(), &request("b", 2)).is_ok());
    drop(pool.dir);
}

#[test]
fn manual_attempts_are_capped_at_fifty_662() {
    assert_eq!(MAX_ATTEMPTS, 50);
}
