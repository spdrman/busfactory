use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{JobId, JobRequest, JobState, ResourceRequest};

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

async fn commits_around_a_head_cancel(waiting: usize) -> (u64, u64, u64) {
    let pool = pool(1);
    let jobs: Vec<JobId> = (0..=waiting)
        .map(|i| pool.submit(&format!("j{i}")))
        .collect();
    let first = pool.commits_in_a_pass().await;
    pool.commits_in_a_pass().await;
    let steady = pool.commits_in_a_pass().await;
    pool.coordinator.cancel(&alice(), jobs[0]).unwrap();
    let mut after_cancel = 0;
    for _ in 0..3 {
        after_cancel += pool.commits_in_a_pass().await;
    }
    (first, steady, after_cancel)
}

#[tokio::test]
async fn a_pass_costs_the_same_commits_however_many_jobs_wait_666() {
    let (first_few, steady_few, cancel_few) = commits_around_a_head_cancel(2).await;
    let (first_many, steady_many, cancel_many) = commits_around_a_head_cancel(9).await;
    assert!(first_many <= 3, "{first_many} commits in the first pass with 9 jobs waiting");
    assert_eq!(first_many, first_few, "the first pass costs more with more jobs waiting");
    assert_eq!(steady_many, 0, "{steady_many} commits in a pass where nothing changed");
    assert_eq!(steady_few, 0);
    assert_eq!(
        cancel_many, cancel_few,
        "cancelling the head of the queue costs more with more jobs waiting"
    );
}

#[tokio::test]
async fn the_queue_position_stays_current_without_being_journalled_666() {
    let pool = pool(1);
    let jobs: Vec<JobId> = (0..4).map(|i| pool.submit(&format!("j{i}"))).collect();
    pool.commits_in_a_pass().await;
    pool.commits_in_a_pass().await;
    let reason = |job: JobId| {
        pool.coordinator
            .status(&alice(), job)
            .unwrap()
            .reason
            .unwrap_or_default()
    };
    assert!(reason(jobs[3]).contains("number 3 in the queue"), "{}", reason(jobs[3]));
    pool.coordinator.cancel(&alice(), jobs[0]).unwrap();
    pool.commits_in_a_pass().await;
    pool.commits_in_a_pass().await;
    assert!(reason(jobs[3]).contains("number 2 in the queue"), "{}", reason(jobs[3]));
}
