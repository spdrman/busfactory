use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::{service_name, TaskState};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{ErrorCode, JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    dir: tempfile::TempDir,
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        dir,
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
        self.coordinator
            .submit(&alice(), &request(key))
            .unwrap()
            .job_id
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
        self.backend.stick_removal(&self.name(job));
        self.coordinator.cancel(&alice(), job).unwrap();
        self.tick().await;
        assert_eq!(self.state(job), JobState::CancelRequested);
        job
    }
}

#[tokio::test]
async fn a_retry_of_a_stuck_cancel_has_the_old_service_asked_to_go_first() {
    let pool = pool();
    let job = pool.stuck_cancel("a", true).await;
    let before = pool.backend.removals();
    pool.coordinator
        .release_cancel(&alice(), job)
        .await
        .unwrap();
    assert!(pool.backend.removals() > before);
    let reply = pool.coordinator.retry(&alice(), job, true).unwrap();
    assert_eq!(reply.attempt_number, 2);
}

#[tokio::test]
async fn the_old_service_is_gone_before_the_new_attempt_exists() {
    let pool = pool();
    let job = pool.stuck_cancel("a", false).await;
    pool.backend.unstick_removal(&pool.name(job));
    pool.coordinator
        .release_cancel(&alice(), job)
        .await
        .unwrap();
    assert!(!pool.backend.has_service(&pool.name(job)));
    pool.coordinator.retry(&alice(), job, false).unwrap();
}

#[tokio::test]
async fn a_retry_is_refused_while_the_backend_cannot_be_asked() {
    let pool = pool();
    let job = pool.stuck_cancel("a", false).await;
    pool.backend.set_unavailable(true);
    assert!(pool
        .coordinator
        .release_cancel(&alice(), job)
        .await
        .is_err());
    let refused = pool.coordinator.retry(&alice(), job, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidState);
    assert_eq!(pool.state(job), JobState::CancelRequested);
}
