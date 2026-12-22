use std::sync::Arc;

use busfactory_devq::auth::{Principal, Tokens};
use busfactory_devq::client::HttpClient;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::server;
use busfactory_devq_core::backend::{service_name, TaskState};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{ErrorCode, JobId, JobRequest, JobState, OutcomeKind, ResourceRequest};

const GIB: u64 = 1 << 30;
const ALICE: &str = "alice-token-0123456789";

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
async fn a_forced_cancel_settles_a_job_the_manager_cannot_stop() {
    let pool = pool();
    let never_started = pool.stuck_cancel("a", false).await;
    let started = pool.stuck_cancel("b", true).await;
    let reply = pool
        .coordinator
        .cancel_force(&alice(), never_started)
        .await
        .unwrap();
    assert_eq!(reply.state, JobState::Cancelled);
    let reply = pool
        .coordinator
        .cancel_force(&alice(), started)
        .await
        .unwrap();
    assert_eq!(reply.state, JobState::OutcomeUnknown);
    for _ in 0..3 {
        pool.tick().await;
    }
    assert_eq!(pool.state(never_started), JobState::Cancelled);
    assert_eq!(pool.state(started), JobState::OutcomeUnknown);
    let outcome = pool
        .coordinator
        .status(&alice(), never_started)
        .unwrap()
        .attempt
        .outcome
        .unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::Cancelled);
}

#[tokio::test]
async fn a_forced_cancel_removes_the_service_when_it_can_and_touches_nobody_else() {
    let pool = pool();
    let target = pool.submit("a");
    let other = pool.submit("b");
    pool.tick().await;
    pool.tick().await;
    let reply = pool
        .coordinator
        .cancel_force(&alice(), target)
        .await
        .unwrap();
    assert_eq!(reply.state, JobState::Cancelled);
    assert!(!pool.backend.has_service(&pool.name(target)));
    assert!(pool.backend.has_service(&pool.name(other)));
    assert_eq!(pool.state(other), JobState::Running);
}

#[tokio::test]
async fn a_forced_cancel_is_for_the_owner_and_leaves_a_finished_job_alone() {
    let pool = pool();
    let job = pool.submit("a");
    pool.tick().await;
    pool.tick().await;
    pool.backend.finish(&pool.name(job), 0);
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Succeeded);
    let bob = Principal {
        name: "bob".into(),
        operator: false,
    };
    let denied = pool.coordinator.cancel_force(&bob, job).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    let reply = pool.coordinator.cancel_force(&alice(), job).await.unwrap();
    assert_eq!(reply.state, JobState::Succeeded);
}

#[tokio::test]
async fn a_job_stuck_in_cancel_requested_can_be_retried() {
    let pool = pool();
    let never_started = pool.stuck_cancel("a", false).await;
    let first = pool.coordinator.status(&alice(), never_started).unwrap();
    pool.coordinator
        .release_cancel(&alice(), never_started)
        .await
        .unwrap();
    let reply = pool
        .coordinator
        .retry(&alice(), never_started, false)
        .unwrap();
    assert_eq!(reply.attempt_number, 2);
    assert_eq!(reply.previous_attempt_id, first.attempt.id);
    assert_eq!(pool.state(never_started), JobState::Queued);

    let started = pool.stuck_cancel("b", true).await;
    pool.coordinator
        .release_cancel(&alice(), started)
        .await
        .unwrap();
    let refused = pool
        .coordinator
        .retry(&alice(), started, false)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::RetryNeedsAcknowledge);
    let reply = pool.coordinator.retry(&alice(), started, true).unwrap();
    assert_eq!(
        (reply.attempt_number, reply.previous_outcome_unknown),
        (2, true)
    );
}

#[tokio::test]
async fn a_job_in_any_terminal_state_can_be_retried() {
    let pool = pool();
    let failed = pool.submit("f");
    let cancelled = pool.submit("c");
    pool.tick().await;
    pool.tick().await;
    pool.backend.finish(&pool.name(failed), 3);
    pool.coordinator.cancel(&alice(), cancelled).unwrap();
    pool.tick().await;
    pool.tick().await;
    assert_eq!(pool.state(failed), JobState::Failed);
    assert_eq!(pool.state(cancelled), JobState::Cancelled);
    for job in [failed, cancelled] {
        let reply = pool.coordinator.retry(&alice(), job, false).unwrap();
        assert_eq!(reply.attempt_number, 2);
    }
}

#[tokio::test]
async fn the_cancel_force_flag_travels_over_http() {
    let pool = pool();
    let path = pool.dir.path().join("tokens.json");
    let tokens = serde_json::json!({"tokens": [{"principal": "alice", "token": ALICE}]});
    std::fs::write(&path, tokens.to_string()).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(server::serve(
        pool.coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let file = pool.dir.path().join("alice.token");
    std::fs::write(&file, ALICE).unwrap();
    let mut config = DevqConfig::default();
    config.client.url = format!("http://localhost:{}", address.port());
    config.client.token_file = Some(file);
    let client = HttpClient::connect(&config).unwrap();
    let job = pool.stuck_cancel("a", false).await;
    let reply = client.force_cancel(job).await.unwrap();
    assert_eq!(reply.state, JobState::Cancelled);
}
