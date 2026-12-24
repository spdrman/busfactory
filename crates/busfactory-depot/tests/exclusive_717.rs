use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::worker_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

struct Pool {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn pool(workers: &[&str]) -> Pool {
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
    let mut config =
        DepotConfig::parse("[nodes.colima]\nlabels = [\"bench\"]\nexclusive = [\"bench\"]\n").unwrap();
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

impl Pool {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> JobId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "bench"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        });
        if !requires.is_empty() {
            wanted["requires"] = serde_json::json!(requires);
        }
        let request: JobRequest = serde_json::from_value(wanted).unwrap();
        self.coordinator.submit(&alice(), &request).unwrap().job_id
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

    fn lands_on(&self, job: JobId, node: &str) -> bool {
        self.placed_on(job)
            .is_some_and(|spec| spec.constraints.iter().any(|c| c == &format!("node.id=={node}")))
    }
}

#[tokio::test]
async fn a_job_that_does_not_require_bench_waits_instead_of_taking_the_bench_node() {
    let pool = pool(&["plain", "colima"]);
    let first = pool.submit("first", 4, &[]);
    pool.tick().await;
    assert!(pool.lands_on(first, "plain"));
    let second = pool.submit("second", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(second), JobState::Queued);
    assert!(pool.placed_on(second).is_none());
    let reason = pool.reason(second);
    assert!(reason.contains("colima takes only jobs that require bench"), "{reason}");
}

#[tokio::test]
async fn a_job_that_requires_bench_lands_on_the_bench_node() {
    let pool = pool(&["plain", "colima"]);
    let job = pool.submit("bench", 2, &["bench"]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    assert!(pool.lands_on(job, "colima"));
}

#[tokio::test]
async fn a_job_only_the_bench_node_could_hold_is_unschedulable_with_the_reason() {
    let pool = pool(&["colima"]);
    let job = pool.submit("plain", 1, &[]);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    assert!(pool.placed_on(job).is_none());
    let reason = pool.reason(job);
    assert!(reason.contains("colima"), "{reason}");
    assert!(reason.contains("only jobs that require bench"), "{reason}");
}

#[tokio::test]
async fn the_worker_snapshot_and_the_workers_list_say_the_node_takes_only_bench_jobs() {
    let pool = pool(&["plain", "colima"]);
    let reply = pool.coordinator.workers().await;
    let colima = reply.workers.iter().find(|w| w.id == "colima").unwrap();
    let json = serde_json::to_value(colima).unwrap();
    assert_eq!(json["exclusive"], serde_json::json!(["bench"]), "{json}");
    let lines = worker_lines(&reply);
    let line = lines.iter().find(|l| l.starts_with("colima")).unwrap();
    assert!(line.contains("only bench jobs"), "{line}");
    let plain = lines.iter().find(|l| l.starts_with("plain")).unwrap();
    assert!(!plain.contains("only"), "{plain}");
}
