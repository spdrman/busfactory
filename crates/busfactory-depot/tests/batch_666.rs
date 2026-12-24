use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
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
    coordinator: Arc<Coordinator>,
}

fn pool(cpus: u64) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: 64 * GIB,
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
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    Pool {
        _dir: dir,
        clock,
        coordinator,
    }
}

impl Pool {
    fn submit(&self, key: &str) -> JobId {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 86_400,
            "queue_timeout_seconds": 20,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator.submit(&alice(), &request).unwrap().job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    async fn commits_in_a_pass(&self) -> u64 {
        let before = self.coordinator.journal_commits();
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.journal_commits() - before
    }
}

#[tokio::test]
async fn a_pass_that_moves_many_jobs_commits_once_666() {
    let pool = pool(32);
    let jobs: Vec<JobId> = (0..8).map(|i| pool.submit(&format!("j{i}"))).collect();
    pool.commits_in_a_pass().await;
    let commits = pool.commits_in_a_pass().await;
    assert!(jobs.iter().all(|j| pool.state(*j) == JobState::Running));
    assert!(commits <= 1, "{commits} commits to follow 8 jobs");
}

#[tokio::test]
async fn a_pass_that_changes_nothing_commits_nothing_666() {
    let pool = pool(32);
    for i in 0..8 {
        pool.submit(&format!("j{i}"));
    }
    pool.commits_in_a_pass().await;
    pool.commits_in_a_pass().await;
    let commits = pool.commits_in_a_pass().await;
    assert_eq!(commits, 0, "{commits} commits in a pass with nothing to record");
}

#[tokio::test]
async fn jobs_that_waited_too_long_expire_in_one_commit_666() {
    let pool = pool(1);
    let jobs: Vec<JobId> = (0..6).map(|i| pool.submit(&format!("j{i}"))).collect();
    pool.commits_in_a_pass().await;
    pool.commits_in_a_pass().await;
    pool.clock.advance(21_000);
    let commits = pool.commits_in_a_pass().await;
    let expired = jobs
        .iter()
        .filter(|j| pool.state(**j) == JobState::TimedOut)
        .count();
    assert_eq!(expired, 5);
    assert!(commits <= 1, "{commits} commits to expire {expired} jobs");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiters_woken_by_a_pass_read_the_committed_state_666() {
    let pool = pool(64);
    let jobs: Vec<JobId> = (0..48).map(|i| pool.submit(&format!("j{i}"))).collect();
    pool.commits_in_a_pass().await;
    let seen: Vec<JobState> = jobs.iter().map(|job| pool.state(*job)).collect();
    let waiting: Vec<_> = jobs
        .iter()
        .map(|job| {
            let coordinator = pool.coordinator.clone();
            let job = *job;
            tokio::spawn(async move { coordinator.wait_change(&alice(), job, 4_000).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    pool.commits_in_a_pass().await;
    let mut slept_though_moved = 0;
    let mut woke = 0;
    for ((waiter, job), before) in waiting.into_iter().zip(&jobs).zip(&seen) {
        let moved = pool.state(*job) != *before;
        match tokio::time::timeout(std::time::Duration::from_secs(3), waiter).await {
            Ok(done) => {
                assert_eq!(done.unwrap().unwrap().job.state, pool.state(*job));
                woke += 1;
            }
            Err(_) if moved => slept_though_moved += 1,
            Err(_) => {}
        }
    }
    assert_eq!(slept_though_moved, 0, "{slept_though_moved} waiters slept through a change");
    assert!(woke >= 32, "only {woke} waiters woke");
}
