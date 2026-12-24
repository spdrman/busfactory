use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, Node};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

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
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[(&str, &[&str])]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    for (id, labels) in workers {
        backend.add_worker(id, size(4, 8));
        config.nodes.insert(
            (*id).into(),
            Node {
                labels: labels.iter().map(|l| (*l).into()).collect(),
                ..Node::default()
            },
        );
    }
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
async fn a_job_that_requires_a_label_lands_on_a_worker_that_has_it() {
    let pool = pool(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let job = pool.submit("a", 1, &["fast-disk"]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    let spec = pool.placed_on(job).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==fast"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn a_job_with_no_requirement_may_use_any_worker() {
    let pool = pool(&[("fast", &["fast-disk"])]);
    let job = pool.submit("a", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}

#[tokio::test]
async fn a_job_needs_every_label_it_requires() {
    let pool = pool(&[("one", &["gpu"]), ("both", &["gpu", "fast-disk"])]);
    let job = pool.submit("a", 1, &["gpu", "fast-disk"]);
    pool.tick().await;
    let spec = pool.placed_on(job).unwrap();
    assert!(spec.constraints.iter().any(|c| c == "node.id==both"));
}

#[tokio::test]
async fn a_label_no_worker_carries_makes_the_job_unschedulable_with_the_reason() {
    let pool = pool(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let job = pool.submit("a", 1, &["display"]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    let reason = pool.reason(job);
    assert!(reason.contains("display"), "{reason}");
    assert!(pool.placed_on(job).is_none());
}

#[tokio::test]
async fn a_job_waits_for_the_labelled_worker_instead_of_taking_a_free_one_without_it() {
    let pool = pool(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let first = pool.submit("first", 4, &["fast-disk"]);
    pool.tick().await;
    assert_eq!(pool.state(first), JobState::Running);
    let second = pool.submit("second", 1, &["fast-disk"]);
    pool.tick().await;
    assert_eq!(pool.state(second), JobState::Queued);
    assert!(pool.placed_on(second).is_none());
}

#[tokio::test]
async fn status_names_the_missing_label_per_worker() {
    let pool = pool(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let first = pool.submit("first", 4, &["fast-disk"]);
    pool.tick().await;
    assert_eq!(pool.state(first), JobState::Running);
    let second = pool.submit("second", 1, &["fast-disk"]);
    pool.tick().await;
    let reason = pool.reason(second);
    assert!(reason.contains("plain lacks fast-disk"), "{reason}");
    assert!(!reason.contains("fast lacks"), "{reason}");
}

#[tokio::test]
async fn the_worker_snapshot_carries_the_configured_labels() {
    let pool = pool(&[("plain", &[]), ("fast", &["fast-disk", "gpu"])]);
    let reply = pool.coordinator.workers().await;
    let labels = |id: &str| {
        reply
            .workers
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.labels.clone())
            .unwrap()
    };
    assert!(labels("plain").is_empty());
    assert_eq!(labels("fast"), ["fast-disk", "gpu"]);
}
