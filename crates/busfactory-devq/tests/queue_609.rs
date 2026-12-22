use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_devq::auth::{Principal, Tokens};
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::server;
use busfactory_devq_core::backend::Backend;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{ErrorCode, JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;
const TOKEN: &str = "alice-token-0123456789";

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool_with(change: impl FnOnce(&mut DevqConfig)) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker("w1", size(4, 8));
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
        },
    );
    change(&mut config);
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Pool {
        dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str, project: Option<&str>, profile: Option<&str>) -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "project": project,
        "profile": profile,
    }))
    .unwrap()
}

impl Pool {
    fn submit(&self, key: &str) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, None, None))
            .unwrap()
            .job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }
}

fn resident_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[tokio::test]
async fn two_hundred_waiting_jobs_cost_no_services_and_stay_cheap() {
    let pool = pool_with(|_| {});
    let mut slowest = Duration::ZERO;
    let mut submit = |key: String| {
        let started = Instant::now();
        let id = pool.submit(&key);
        slowest = slowest.max(started.elapsed());
        id
    };
    let first: Vec<JobId> = (0..100).map(|i| submit(format!("a{i}"))).collect();
    pool.tick().await;
    let after_first = resident_kib();
    let rest: Vec<JobId> = (100..200).map(|i| submit(format!("a{i}"))).collect();
    pool.tick().await;
    let after_all = resident_kib();
    assert!(
        slowest < Duration::from_secs(1),
        "a submission took {slowest:?}"
    );

    assert_eq!(pool.backend.creates(), 4);
    let running = first
        .iter()
        .chain(&rest)
        .filter(|j| pool.state(**j) == JobState::Running);
    assert_eq!(running.count(), 4);
    assert_eq!(pool.backend.list_owned().await.unwrap().len(), 4);

    if let (Some(a), Some(b)) = (after_first, after_all) {
        assert!(
            b < a + 32 * 1024,
            "resident memory grew from {a} to {b} KiB"
        );
    }

    let waiting = *rest.last().unwrap();
    let started = Instant::now();
    pool.coordinator.cancel(&alice(), waiting).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(pool.state(waiting), JobState::Cancelled);
    assert_eq!(pool.backend.list_owned().await.unwrap().len(), 4);

    let listed = Instant::now();
    pool.coordinator.workers().await;
    pool.coordinator.queue().await.unwrap();
    assert!(listed.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn the_queue_limit_says_which_setting_and_when_to_retry() {
    let pool = pool_with(|c| c.pool.max_accepted_jobs = 5);
    for i in 0..5 {
        pool.submit(&format!("k{i}"));
    }
    let full = pool
        .coordinator
        .submit(&alice(), &request("k5", None, None))
        .unwrap_err();
    assert_eq!(full.code, ErrorCode::QuotaExceeded);
    assert!(full.retryable);
    assert!(
        full.message.contains("pool.max_accepted_jobs"),
        "{}",
        full.message
    );
    assert!(full.message.contains("retry"), "{}", full.message);
}

#[tokio::test]
async fn one_project_cannot_fill_the_queue() {
    let pool = pool_with(|c| c.pool.max_jobs_per_project = 3);
    for i in 0..3 {
        pool.coordinator
            .submit(&alice(), &request(&format!("a{i}"), Some("alpha"), None))
            .unwrap();
    }
    let over = pool
        .coordinator
        .submit(&alice(), &request("a3", Some("alpha"), None))
        .unwrap_err();
    assert_eq!(over.code, ErrorCode::QuotaExceeded);
    assert!(over.message.contains("alpha"), "{}", over.message);
    assert!(
        over.message.contains("pool.max_jobs_per_project"),
        "{}",
        over.message
    );
    pool.coordinator
        .submit(&alice(), &request("b0", Some("beta"), None))
        .unwrap();
    pool.coordinator
        .submit(&alice(), &request("none", None, None))
        .unwrap();
}

#[tokio::test]
async fn the_queue_view_counts_waits_per_profile_and_names_why_the_head_waits() {
    let pool = pool_with(|_| {});
    for i in 0..4 {
        pool.coordinator
            .submit(
                &alice(),
                &request(&format!("run{i}"), None, Some("unit-test")),
            )
            .unwrap();
    }
    pool.tick().await;
    pool.clock.advance(90_000);
    let head = pool
        .coordinator
        .submit(&alice(), &request("head", None, Some("build")))
        .unwrap()
        .job_id;
    pool.clock.advance(10_000);
    pool.tick().await;

    let queue = pool.coordinator.queue().await.unwrap();
    assert_eq!(queue.queued, 1);
    assert_eq!(queue.outstanding, 4);
    assert_eq!(queue.accepted_limit, 1000);
    assert_eq!(queue.per_project_limit, 500);
    assert_eq!(queue.profiles.len(), 1);
    assert_eq!(queue.profiles[0].profile, "build");
    assert_eq!(queue.profiles[0].queued, 1);
    assert_eq!(queue.profiles[0].oldest_wait_ms, 10_000);
    let why = queue.head_reason.unwrap();
    assert!(why.contains("w1") && why.contains("cpu"), "{why}");
    assert_eq!(
        pool.coordinator
            .status(&alice(), head)
            .unwrap()
            .reason
            .as_deref(),
        Some(why.as_str())
    );
}

#[tokio::test]
async fn a_queue_longer_than_the_pool_can_start_in_time_is_a_warning() {
    let pool = pool_with(|c| c.limits.queue_timeout_seconds = 1200);
    for i in 0..10 {
        pool.submit(&format!("k{i}"));
    }
    let queue = pool.coordinator.queue().await.unwrap();
    assert_eq!(queue.startable_within_timeout, 12);
    assert_eq!(queue.warning(), None);
    for i in 10..20 {
        pool.submit(&format!("k{i}"));
    }
    let queue = pool.coordinator.queue().await.unwrap();
    assert_eq!(queue.queued, 20);
    let warning = queue.warning().unwrap();
    assert!(
        warning.contains("20") && warning.contains("12"),
        "{warning}"
    );
}

#[tokio::test]
async fn the_http_refusal_carries_retry_after() {
    let pool = pool_with(|c| c.pool.max_accepted_jobs = 1);
    let path = pool.dir.path().join("tokens.json");
    std::fs::write(
        &path,
        format!(r#"{{"tokens":[{{"principal":"alice","token":"{TOKEN}"}}]}}"#),
    )
    .unwrap();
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
    let http = reqwest::Client::new();
    let send = |key: &str| {
        http.post(format!("http://{address}/v1/jobs"))
            .bearer_auth(TOKEN)
            .body(serde_json::to_vec(&request(key, None, None)).unwrap())
            .send()
    };
    assert!(send("one").await.unwrap().status().is_success());
    let refused = send("two").await.unwrap();
    assert_eq!(refused.status().as_u16(), 429);
    let wait: u64 = refused
        .headers()
        .get("retry-after")
        .expect("a Retry-After header")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait >= 1);

    let queue = http
        .get(format!("http://{address}/v1/queue"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(queue.status().as_u16(), 200);
    let body: serde_json::Value = serde_json::from_slice(&queue.bytes().await.unwrap()).unwrap();
    assert_eq!(body["queued"], 1);
}
