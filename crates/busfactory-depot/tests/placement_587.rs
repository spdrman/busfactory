use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::backend::{Backend, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    Arch, AttemptId, Availability, JobId, JobRequest, Platform, ResourceRequest, WorkerInfo,
};
use serde_json::{json, Value};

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

fn pool(workers: &[(&str, ResourceRequest)]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, total) in workers {
        backend.add_worker(id, *total);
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64, gib: u64) -> JobRequest {
    serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": gib * GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Pool {
    async fn foreign(&self, cpus: u64, gib: u64) {
        let other = ServiceSpec {
            pool: "other".into(),
            job_id: JobId::new(),
            attempt_id: AttemptId::new(),
            attempt_number: 1,
            image: format!("registry.local/other@sha256:{}", "b".repeat(64)),
            command: vec!["sleep".into(), "infinity".into()],
            env: Default::default(),
            resources: size(cpus, gib),
            reserve_memory_bytes: None,
            pids_limit: 64,
            platform: Default::default(),
            constraints: Vec::new(),
            secrets: Vec::new(),
            gpus: 0,
            caches: Vec::new(),
            binds: Vec::new(),
        };
        self.backend.create(&other).await.unwrap();
    }

    fn submit(&self, key: &str, cpus: u64, gib: u64) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, cpus, gib))
            .unwrap()
            .job_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn status(&self, job: JobId) -> Value {
        serde_json::to_value(self.coordinator.status(&alice(), job).unwrap()).unwrap()
    }
}

fn node<'a>(status: &'a Value, worker: &str) -> &'a Value {
    status["placement"]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("no placement: {status}"))
        .iter()
        .find(|n| n["worker"] == worker)
        .unwrap_or_else(|| panic!("no node {worker}: {status}"))
}

fn kinds(node: &Value) -> Vec<&str> {
    node["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["kind"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_waiting_job_says_which_resource_is_short_on_which_node() {
    let pool = pool(&[("small-cpu", size(4, 16)), ("small-memory", size(16, 2))]);
    pool.foreign(3, 1).await;
    let job = pool.submit("a", 2, 4);
    pool.tick().await;
    let status = pool.status(job);
    assert_eq!(status["state"], "queued");
    assert_eq!(kinds(node(&status, "small-cpu")), ["cpu"]);
    let cpu = &node(&status, "small-cpu")["blockers"][0];
    assert_eq!(cpu["wanted_nano_cpus"], 2_000_000_000u64);
    assert_eq!(cpu["free_nano_cpus"], 1_000_000_000u64);
    assert_eq!(kinds(node(&status, "small-memory")), ["memory"]);
    let memory = &node(&status, "small-memory")["blockers"][0];
    assert_eq!(memory["wanted_bytes"], 4 * GIB);
    assert_eq!(memory["free_bytes"], 2 * GIB);
}

#[tokio::test]
async fn a_node_that_could_take_the_job_has_no_blockers() {
    let pool = pool(&[("w1", size(4, 8))]);
    let first = pool.submit("a", 4, 4);
    let second = pool.submit("b", 4, 4);
    pool.tick().await;
    assert_eq!(pool.status(first)["state"], "running");
    assert!(pool.status(first).get("placement").is_none());
    let waiting = pool.status(second);
    assert_eq!(kinds(node(&waiting, "w1")), ["cpu"]);
}

#[tokio::test]
async fn the_queue_position_counts_the_jobs_ahead() {
    let pool = pool(&[("w1", size(4, 8))]);
    let running = pool.submit("a", 4, 4);
    let next = pool.submit("b", 4, 4);
    let after = pool.submit("c", 4, 4);
    pool.tick().await;
    assert_eq!(pool.status(running)["state"], "running");
    assert_eq!(pool.status(next)["placement"]["queue_position"], 1);
    assert_eq!(pool.status(after)["placement"]["queue_position"], 2);
}

#[tokio::test]
async fn a_node_of_the_other_platform_or_not_in_the_pool_or_down_says_so() {
    let pool = pool(&[("amd", size(2, 4))]);
    let worker = |id: &str, arch, eligible, availability| WorkerInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible,
        availability,
        total: size(16, 32),
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        host: None,
        availability_reason: None,
        disk: None,
    };
    pool.backend
        .add_worker_info(worker("arm", Arch::Arm64, true, Availability::Ready));
    pool.backend
        .add_worker_info(worker("outside", Arch::Amd64, false, Availability::Ready));
    pool.backend
        .add_worker_info(worker("down", Arch::Amd64, true, Availability::Down));
    pool.foreign(2, 1).await;
    let job = pool.submit("a", 2, 2);
    pool.tick().await;
    let status = pool.status(job);
    assert_eq!(status["state"], "queued");
    assert_eq!(kinds(node(&status, "arm")), ["platform"]);
    assert_eq!(node(&status, "arm")["blockers"][0]["wanted"]["arch"], "amd64");
    assert_eq!(node(&status, "arm")["blockers"][0]["node"]["arch"], "arm64");
    assert_eq!(kinds(node(&status, "outside")), ["not_eligible"]);
    assert_eq!(kinds(node(&status, "down")), ["not_ready"]);
    assert_eq!(kinds(node(&status, "amd")), ["cpu"]);
}

#[tokio::test]
async fn list_shows_reserved_against_total_for_every_worker() {
    let pool = pool(&[("w1", size(4, 8)), ("w2", size(8, 16))]);
    pool.foreign(3, 2).await;
    pool.tick().await;
    let page = serde_json::to_value(
        pool.coordinator
            .list(&alice(), &ListQuery::default())
            .unwrap(),
    )
    .unwrap();
    let workers = page["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    let busy = workers
        .iter()
        .find(|w| w["reserved"]["nano_cpus"] == 3_000_000_000u64)
        .unwrap_or_else(|| panic!("{page}"));
    assert!(busy["total"]["nano_cpus"].as_u64().unwrap() >= 3_000_000_000);
}
