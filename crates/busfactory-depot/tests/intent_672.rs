use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, PendingReason, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::worker::Availability;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;
const PAST_START_TIMEOUT: u64 = 601_000;
const QUEUE_TIMEOUT: u64 = 14_400;
const SHORT_QUEUE_TIMEOUT: u64 = 300;
const PAST_SHORT_QUEUE_TIMEOUT: u64 = 301_000;
const PAST_EXECUTION_TIMEOUT: u64 = 4_000_000;

struct Pool {
    config: DepotConfig,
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
        self.submit_as("k")
    }

    fn submit_as(&self, key: &str) -> JobId {
        self.submit_waiting_at_most(key, QUEUE_TIMEOUT)
    }

    fn submit_waiting_at_most(&self, key: &str, queue_timeout_seconds: u64) -> JobId {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 3600,
            "queue_timeout_seconds": queue_timeout_seconds,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator().submit(&alice(), &request).unwrap().job_id
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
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
        use busfactory_depot_core::backend::Backend;
        let _ = self.backend.remove(name).await;
        assert!(!self.backend.has_service(name));
        self.restart();
    }

    fn restart(&mut self) {
        self.backend.forget_doubtful();
        self.coordinator = None;
        self.coordinator = Some(
            Coordinator::open(self.config.clone(), None, self.backend.clone(), self.clock.clone()).unwrap(),
        );
    }

    async fn commits_in_a_pass(&self) -> u64 {
        let before = self.coordinator().journal_commits();
        self.tick().await;
        self.coordinator().journal_commits() - before
    }

    async fn killed(&mut self, name: &str, kill: Kill) {
        match kill {
            Kill::BeforeTheRemoval => {
                self.backend.stick_removal(name);
                self.tick().await;
                assert!(self.backend.has_service(name));
                self.restart();
                self.backend.unstick_removal(name);
            }
            Kill::AfterTheRemoval => {
                self.backend.halt_after_removing(name);
                let pass = tokio::time::timeout(Duration::from_secs(2), self.coordinator().reconcile()).await;
                assert!(pass.is_err(), "the pass did not reach the removal");
                assert!(!self.backend.has_service(name));
                self.backend.resume_removals();
                self.restart();
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Kill {
    BeforeTheRemoval,
    AfterTheRemoval,
}

const KILLS: [Kill; 2] = [Kill::BeforeTheRemoval, Kill::AfterTheRemoval];

async fn running(workers: &[&str]) -> (Pool, JobId, String) {
    let pool = pool(workers);
    let job = pool.submit();
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::Running);
    let name = pool.name(job);
    (pool, job, name)
}

async fn starting(workers: &[&str], queue_timeout_seconds: u64) -> (Pool, JobId, String) {
    let pool = pool(workers);
    let job = pool.submit_waiting_at_most("k", queue_timeout_seconds);
    pool.tick().await;
    let name = pool.name(job);
    pool.backend.set_task(&name, TaskState::Starting, None);
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Starting);
    (pool, job, name)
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
    let job = pool.submit_waiting_at_most("k", SHORT_QUEUE_TIMEOUT);
    pool.tick().await;
    pool.backend.set_task(&pool.name(job), TaskState::Starting, None);
    pool.tick().await;
    assert_eq!(pool.status(job).state, JobState::Starting);
    let name = pool.name(job);
    pool.backend.stick_removal(&name);
    pool.clock.advance(PAST_SHORT_QUEUE_TIMEOUT);
    pool.ticks().await;
    pool.restart_after_the_service_was_removed(&name).await;
    pool.ticks().await;
    let now = pool.status(job);
    assert_eq!(now.state, JobState::TimedOut, "{:?}", now.reason);
    assert_eq!(now.reason.as_deref(), Some("did not start within its queue timeout"));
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

#[tokio::test]
async fn a_requeue_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut pool, job, name) = starting(&["w1", "w2"], QUEUE_TIMEOUT).await;
        pool.clock.advance(PAST_START_TIMEOUT);
        pool.killed(&name, kill).await;
        pool.clock.advance(61_000);
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.attempt.number, 2, "{kill:?}: {:?} {:?}", now.state, now.reason);
        assert_eq!(now.state, JobState::Running, "{kill:?}");
        assert_eq!(pool.backend.creates(), 2, "{kill:?}");
    }
}

#[tokio::test]
async fn a_queue_timeout_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut pool, job, name) = starting(&["w1"], SHORT_QUEUE_TIMEOUT).await;
        pool.clock.advance(PAST_SHORT_QUEUE_TIMEOUT);
        pool.killed(&name, kill).await;
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.state, JobState::TimedOut, "{kill:?}: {:?}", now.reason);
        assert_eq!(now.reason.as_deref(), Some("did not start within its queue timeout"), "{kill:?}");
        assert_eq!(now.attempt.number, 1, "{kill:?}");
    }
}

#[tokio::test]
async fn an_execution_timeout_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut pool, job, name) = running(&["w1"]).await;
        pool.clock.advance(PAST_EXECUTION_TIMEOUT);
        pool.killed(&name, kill).await;
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.state, JobState::TimedOut, "{kill:?}: {:?}", now.reason);
    }
}

#[tokio::test]
async fn an_unschedulable_stop_killed_at_any_point_is_finished_after_the_restart() {
    for kill in KILLS {
        let mut pool = pool(&["w1"]);
        let job = pool.submit();
        pool.tick().await;
        let name = pool.name(job);
        pool.backend.remove_worker("w1");
        pool.backend.add_worker(
            "w1",
            ResourceRequest { nano_cpus: 500_000_000, memory_bytes: GIB / 2 },
        );
        pool.backend
            .set_task(&name, TaskState::Pending(PendingReason::InsufficientResources), None);
        pool.killed(&name, kill).await;
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.state, JobState::Unschedulable, "{kill:?}: {:?}", now.reason);
    }
}

#[tokio::test]
async fn a_task_the_node_refused_killed_at_any_point_of_its_stop_stays_an_infrastructure_failure() {
    for kill in KILLS {
        let (mut pool, job, name) = running(&["w1"]).await;
        pool.backend.set_task(&name, TaskState::Rejected, None);
        pool.killed(&name, kill).await;
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.state, JobState::InfrastructureFailed, "{kill:?}: {:?}", now.reason);
    }
}

#[tokio::test]
async fn a_cancel_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut pool, job, name) = running(&["w1"]).await;
        pool.coordinator().cancel(&alice(), job).unwrap();
        pool.killed(&name, kill).await;
        pool.ticks().await;
        let now = pool.status(job);
        assert_eq!(now.state, JobState::Cancelled, "{kill:?}: {:?}", now.reason);
    }
}

#[tokio::test]
async fn the_backend_is_told_again_after_a_restart_which_removals_are_doubtful() {
    let (mut pool, job, name) = running(&["w1"]).await;
    pool.backend.set_availability("w1", Availability::Down);
    pool.clock.advance(PAST_EXECUTION_TIMEOUT);
    pool.ticks().await;
    assert_eq!(pool.backend.doubtful_nodes(&name), vec!["w1".to_string()]);
    pool.restart();
    assert_eq!(pool.backend.doubtful_nodes(&name), vec!["w1".to_string()]);
    pool.ticks().await;
    assert!(!pool.status(job).state.is_settled());
    pool.backend.set_availability("w1", Availability::Ready);
    pool.ticks().await;
    assert_eq!(pool.status(job).state, JobState::TimedOut);
    assert!(pool.backend.doubtful_nodes(&name).is_empty());
}

#[tokio::test]
async fn a_draining_node_does_not_hold_a_doubtful_removal_open() {
    let (mut pool, job, name) = running(&["w1"]).await;
    pool.backend.set_availability("w1", Availability::Down);
    pool.clock.advance(PAST_EXECUTION_TIMEOUT);
    pool.ticks().await;
    pool.restart();
    pool.backend.set_availability("w1", Availability::Draining);
    pool.ticks().await;
    let now = pool.status(job);
    assert_eq!(now.state, JobState::TimedOut, "{:?}", now.reason);
    assert!(pool.backend.doubtful_nodes(&name).is_empty());
}

async fn commits_to_stop_past_the_deadline(jobs: usize) -> u64 {
    let pool = pool(&["w1"]);
    pool.backend.remove_worker("w1");
    pool.backend.add_worker("w1", ResourceRequest { nano_cpus: 64_000_000_000, memory_bytes: 128 * GIB });
    let ids: Vec<JobId> = (0..jobs).map(|i| pool.submit_as(&format!("j{i}"))).collect();
    pool.ticks().await;
    assert!(ids.iter().all(|job| pool.status(*job).state == JobState::Running));
    pool.clock.advance(PAST_EXECUTION_TIMEOUT);
    let commits = pool.commits_in_a_pass().await;
    for job in ids {
        assert_eq!(pool.status(job).state, JobState::TimedOut);
    }
    commits
}

async fn commits_to_requeue(jobs: usize) -> u64 {
    let pool = pool(&["w1"]);
    pool.backend.remove_worker("w1");
    pool.backend.add_worker("w1", ResourceRequest { nano_cpus: 64_000_000_000, memory_bytes: 128 * GIB });
    let ids: Vec<JobId> = (0..jobs).map(|i| pool.submit_as(&format!("j{i}"))).collect();
    pool.tick().await;
    for job in &ids {
        pool.backend.set_task(&pool.name(*job), TaskState::Starting, None);
    }
    pool.tick().await;
    pool.clock.advance(PAST_START_TIMEOUT);
    let commits = pool.commits_in_a_pass().await;
    for job in ids {
        let now = pool.status(job);
        assert_eq!((now.attempt.number, now.state), (2, JobState::Queued), "{:?}", now.reason);
    }
    commits
}

#[tokio::test]
async fn stopping_jobs_past_their_deadline_costs_the_same_commits_however_many_there_are() {
    let one = commits_to_stop_past_the_deadline(1).await;
    let eight = commits_to_stop_past_the_deadline(8).await;
    assert_eq!(eight, one, "stopping 8 jobs costs more commits than stopping 1");
    assert!(eight <= 3, "{eight} commits to stop 8 jobs");
}

#[tokio::test]
async fn requeueing_jobs_that_never_started_costs_the_same_commits_however_many_there_are() {
    let one = commits_to_requeue(1).await;
    let eight = commits_to_requeue(8).await;
    assert_eq!(eight, one, "requeueing 8 jobs costs more commits than requeueing 1");
    assert!(eight <= 4, "{eight} commits to requeue 8 jobs");
}

async fn racing_a_requeue(cancel: impl AsyncFnOnce(&Pool, JobId)) -> busfactory_depot_core::JobStatus {
    let (pool, job, name) = starting(&["w1", "w2"], QUEUE_TIMEOUT).await;
    pool.clock.advance(PAST_START_TIMEOUT);
    pool.backend.halt_after_removing(&name);
    let coordinator = pool.coordinator().clone();
    let pass = tokio::spawn(async move { coordinator.reconcile().await });
    while pool.backend.has_service(&name) {
        tokio::task::yield_now().await;
    }
    cancel(&pool, job).await;
    pool.backend.resume_removals();
    pass.await.unwrap().unwrap();
    pool.ticks().await;
    pool.status(job)
}

#[tokio::test]
async fn a_cancel_that_arrives_while_a_requeue_is_stopped_is_not_brought_back() {
    let now = racing_a_requeue(async |pool, job| {
        pool.coordinator().cancel(&alice(), job).unwrap();
    })
    .await;
    assert_eq!((now.attempt.number, now.state), (1, JobState::Cancelled), "{:?}", now.reason);
}

#[tokio::test]
async fn a_forced_cancel_that_finishes_a_requeue_first_is_not_brought_back() {
    let now = racing_a_requeue(async |pool, job| {
        pool.coordinator().cancel_force(&alice(), job).await.unwrap();
    })
    .await;
    assert_eq!((now.attempt.number, now.state), (1, JobState::Cancelled), "{:?}", now.reason);
}
