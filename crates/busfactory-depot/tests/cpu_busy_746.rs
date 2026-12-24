use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::worker_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::worker::{CpuInfo, Hardware, NodeLoad};
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn size(cpus: u64) -> ResourceRequest {
    ResourceRequest { nano_cpus: cpus * 1_000_000_000, memory_bytes: 16 * GIB }
}

fn alice() -> Principal {
    Principal { name: "alice".into(), operator: false }
}

fn load(cpu_pct: u32, busy: Option<u32>, load1_x100: u32) -> NodeLoad {
    NodeLoad { cpu_pct, io_pct: 0, memory_pct: 1, load1_x100, cpu_busy_pct: busy }
}

fn threads(n: u32) -> Hardware {
    Hardware { cpu: Some(CpuInfo { model: None, cores: None, threads: Some(n) }), ..Hardware::default() }
}

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[(&str, u64)]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, cpus) in workers {
        backend.add_worker(id, size(*cpus));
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
    config.pool.max_outstanding_services = 1;
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    Pool { _dir: dir, clock, coordinator }
}

impl Pool {
    fn submit(&self, key: &str) -> JobId {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator.submit(&alice(), &request).unwrap().job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    fn placed_on(&self, job: JobId) -> Option<String> {
        self.coordinator.status(&alice(), job).unwrap().attempt.worker_id
    }

    fn audited(&self, kind: &str) -> Vec<serde_json::Value> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == kind)
            .map(|e| serde_json::json!({ "subject": e.subject, "detail": e.detail }))
            .collect()
    }

    async fn read_after_ten_seconds(&self, busy: u32) {
        self.clock.advance(10_000);
        self.coordinator.report_load("mars", load(92, Some(busy), 700));
        self.coordinator.reconcile().await.unwrap();
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }
}

#[tokio::test]
async fn a_throttled_but_mostly_idle_node_takes_a_job() {
    let pool = pool(&[("mars", 27)]);
    pool.coordinator.report_load("mars", load(92, Some(29), 700));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    assert_eq!(pool.coordinator.workers().await.workers[0].held_back, None);
}

#[tokio::test]
async fn a_node_that_is_really_busy_is_held_back_with_both_numbers() {
    let pool = pool(&[("mars", 27)]);
    pool.coordinator.report_load("mars", load(92, Some(95), 700));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    let workers = pool.coordinator.workers().await.workers;
    assert_eq!(workers[0].held_back.as_deref(), Some("cpu 95% busy, pressure 92%"));
    let reason = pool.coordinator.status(&alice(), job).unwrap().reason.unwrap_or_default();
    assert!(reason.contains("held back") && reason.contains("95% busy"), "{reason}");
}

#[tokio::test]
async fn an_old_guard_with_a_load_under_the_thread_count_takes_a_job() {
    let pool = pool(&[("mars", 27)]);
    pool.coordinator.report_hardware("mars", threads(28));
    pool.coordinator.report_load("mars", load(92, None, 700));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}

#[tokio::test]
async fn an_old_guard_with_a_load_over_the_thread_count_is_held_back() {
    let pool = pool(&[("mars", 27)]);
    pool.coordinator.report_hardware("mars", threads(28));
    pool.coordinator.report_load("mars", load(92, None, 3100));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    let held = pool.coordinator.workers().await.workers[0].held_back.clone().unwrap_or_default();
    assert!(held.contains("pressure 92%") && held.contains("28 threads"), "{held}");
}

#[tokio::test]
async fn the_score_of_a_throttled_but_idle_node_beats_a_truly_busy_one() {
    let pool = pool(&[("a-busy", 8), ("z-throttled", 8)]);
    pool.coordinator.report_load("a-busy", load(5, Some(70), 100));
    pool.coordinator.report_load("z-throttled", load(70, Some(10), 100));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("z-throttled"));
}

#[tokio::test]
async fn an_old_guards_cpu_pressure_does_not_lower_its_score() {
    let pool = pool(&[("a-big", 8), ("z-small", 6)]);
    pool.coordinator.report_load("a-big", load(70, None, 100));
    pool.coordinator.report_load("z-small", load(0, None, 100));
    let job = pool.submit("a");
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("a-big"));
}

#[tokio::test]
async fn workers_and_the_queue_name_both_figures() {
    let pool = pool(&[("mars", 2)]);
    pool.coordinator.report_load("mars", load(92, Some(29), 700));
    pool.submit("running");
    pool.tick().await;
    let head = pool.submit("head");
    pool.tick().await;
    assert_eq!(pool.state(head), JobState::Queued);
    let reply = pool.coordinator.workers().await;
    let lines = worker_lines(&reply).join("\n");
    assert!(lines.contains("cpu 29% busy, pressure 92%"), "{lines}");
    let queue = serde_json::to_string(&pool.coordinator.queue().await.unwrap()).unwrap();
    assert!(queue.contains("\"cpu_busy_pct\":29"), "{queue}");
}

#[tokio::test]
async fn the_start_and_end_of_a_hold_back_go_into_the_audit_once_each() {
    let pool = pool(&[("mars", 27)]);
    let entries = |kind: &str| pool.audited(kind);
    pool.coordinator.report_load("mars", load(92, Some(95), 700));
    pool.tick().await;
    let started = entries("hold_back_start");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["subject"], "mars");
    assert_eq!(started[0]["detail"]["reason"], "cpu 95% busy, pressure 92%");
    assert_eq!(started[0]["detail"]["cpu_busy_pct"], 95);
    assert_eq!(started[0]["detail"]["cpu_pct"], 92);
    assert!(entries("hold_back_end").is_empty());
    for _ in 0..12 {
        pool.read_after_ten_seconds(20).await;
    }
    let ended = entries("hold_back_end");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["subject"], "mars");
    assert_eq!(ended[0]["detail"]["reason"], "cpu 95% busy, pressure 92%");
    assert_eq!(entries("hold_back_start").len(), 1);
}

#[tokio::test]
async fn a_reading_that_swings_around_the_limit_is_one_entry_pair_and_not_one_per_swing() {
    let pool = pool(&[("mars", 27)]);
    for _ in 0..20 {
        pool.read_after_ten_seconds(95).await;
        pool.read_after_ten_seconds(70).await;
    }
    assert_eq!(pool.audited("hold_back_start").len(), 1);
    assert!(pool.audited("hold_back_end").is_empty());
    for _ in 0..12 {
        pool.read_after_ten_seconds(20).await;
    }
    let ended = pool.audited("hold_back_end");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["detail"]["held_ms"], 380_000);
    assert_eq!(ended[0]["detail"]["cpu_busy_pct"], 20);
}

#[tokio::test]
async fn a_held_job_is_not_journalled_again_for_every_new_reading() {
    let pool = pool(&[("mars", 27)]);
    pool.coordinator.report_load("mars", load(92, Some(95), 700));
    pool.submit("a");
    pool.tick().await;
    let before = pool.coordinator.journal_commits();
    pool.coordinator.report_load("mars", load(88, Some(97), 810));
    pool.tick().await;
    assert_eq!(pool.coordinator.journal_commits(), before);
}
