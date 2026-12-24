use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::worker_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{ServiceSpec, service_name};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

const BENCH_NODE: &str = r#"
[nodes.bench]
labels = ["bench"]
exclusive = ["bench"]
"#;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(toml: &str, workers: &[&str]) -> Pool {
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
    let mut config = DepotConfig::parse(toml).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64, requires: &[&str]) -> JobRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if !requires.is_empty() {
        wanted["requires"] = serde_json::json!(requires);
    }
    serde_json::from_value(wanted).unwrap()
}

impl Pool {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, cpus, requires))
            .unwrap()
            .job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    fn reason(&self, job: JobId) -> String {
        self.coordinator
            .status(&alice(), job)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn placed_on(&self, job: JobId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", job, 1))
    }
}

#[tokio::test]
async fn issue_720_an_exclusive_node_takes_a_job_that_requires_its_labels() {
    let pool = pool(BENCH_NODE, &["open", "bench"]);
    let job = pool.submit("bench-720", 1, &["bench"]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    let spec = pool.placed_on(job).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==bench"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn issue_720_a_job_with_no_requirement_never_lands_on_an_exclusive_node() {
    let pool = pool(BENCH_NODE, &["bench"]);
    let job = pool.submit("plain-720", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    let reason = pool.reason(job);
    assert!(
        reason.contains("bench takes only jobs that require bench"),
        "{reason}"
    );
    assert!(pool.placed_on(job).is_none());
}

#[tokio::test]
async fn issue_720_a_job_with_no_requirement_goes_to_the_open_worker_instead() {
    let pool = pool(BENCH_NODE, &["bench", "open"]);
    let job = pool.submit("plain-720", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    let spec = pool.placed_on(job).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==open"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn issue_720_a_busy_open_worker_does_not_push_jobs_onto_the_exclusive_one() {
    let pool = pool(BENCH_NODE, &["open", "bench"]);
    let first = pool.submit("first-720", 4, &[]);
    pool.tick().await;
    assert_eq!(pool.state(first), JobState::Running);
    let second = pool.submit("second-720", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(second), JobState::Queued);
    assert!(pool.placed_on(second).is_none());
}

#[tokio::test]
async fn issue_720_a_job_must_require_every_exclusive_label_to_use_the_node() {
    let pool = pool(
        r#"
[nodes.both]
labels = ["gpu", "bench"]
exclusive = ["gpu", "bench"]
"#,
        &["both"],
    );
    let job = pool.submit("half-720", 1, &["gpu"]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    let reason = pool.reason(job);
    assert!(
        reason.contains("both takes only jobs that require gpu, bench"),
        "{reason}"
    );
}

#[test]
fn issue_720_exclusive_must_name_labels_the_node_has() {
    let refused = DepotConfig::parse(
        r#"
[nodes.bench]
labels = ["fast-disk"]
exclusive = ["bench"]
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("nodes.bench: exclusive label \"bench\" is not one of its labels"),
        "{refused}"
    );
}

#[tokio::test]
async fn issue_720_workers_say_a_node_takes_only_its_label_and_which() {
    let pool = pool(BENCH_NODE, &["open", "bench"]);
    let reply = pool.coordinator.workers().await;
    let lines = worker_lines(&reply);
    let bench = lines.iter().find(|l| l.starts_with("bench")).unwrap();
    assert!(bench.contains("[bench] only bench jobs"), "{bench}");
    let open = lines.iter().find(|l| l.starts_with("open")).unwrap();
    assert!(!open.contains("only"), "{open}");
}
