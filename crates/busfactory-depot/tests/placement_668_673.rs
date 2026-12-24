use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{NodeChange, Standing};
use busfactory_depot_core::backend::{service_name, Backend};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::worker::{NodeLoad, WorkerInfo};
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

fn load(io_pct: u32, cpu_pct: u32) -> NodeLoad {
    NodeLoad {
        cpu_pct,
        io_pct,
        memory_pct: 1,
        load1_x100: 100,
        cpu_busy_pct: None,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[(&str, ResourceRequest)], expected: &[&str]) -> Pool {
    pool_with(workers, expected, 32)
}

fn pool_with(workers: &[(&str, ResourceRequest)], expected: &[&str], ceiling: u32) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, total) in workers {
        backend.add_worker(id, *total);
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.pool.max_outstanding_services = ceiling;
    config.pool.expected_workers = expected.iter().map(|n| n.to_string()).collect();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Pool {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64) -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Pool {
    fn submit(&self, key: &str, cpus: u64) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, cpus))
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

    fn placed_on(&self, job: JobId) -> Option<String> {
        self.coordinator
            .status(&alice(), job)
            .unwrap()
            .attempt
            .worker_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn set_eligible(&self, id: &str, eligible: bool, why: &str) {
        let mut worker: WorkerInfo = self
            .backend
            .workers()
            .await
            .unwrap()
            .into_iter()
            .find(|w| w.id == id)
            .unwrap();
        self.backend.remove_worker(id);
        worker.eligible = eligible;
        worker.ineligible_reasons = if eligible { Vec::new() } else { vec![why.to_string()] };
        self.backend.add_worker_info(worker);
    }

    async fn take_out(&self, id: &str, why: &str) {
        self.set_eligible(id, false, why).await;
    }

    async fn bring_back(&self, id: &str) {
        self.set_eligible(id, true, "").await;
    }
}

#[tokio::test]
async fn a_small_job_goes_to_the_node_with_the_most_room_left() {
    let pool = pool(&[("roomy", size(8, 16)), ("snug", size(2, 8))], &[]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert!(pool.backend.spec(&service_name("local", job, 1)).is_some());
    assert_eq!(pool.placed_on(job).as_deref(), Some("roomy"));
}

#[tokio::test]
async fn jobs_spread_over_equal_nodes_instead_of_filling_the_first() {
    let pool = pool(&[("a", size(4, 8)), ("b", size(4, 8))], &[]);
    let first = pool.submit("one", 1);
    let second = pool.submit("two", 1);
    pool.tick().await;
    let nodes = [pool.placed_on(first), pool.placed_on(second)];
    assert_ne!(nodes[0], nodes[1], "{nodes:?}");
}

#[tokio::test]
async fn a_node_with_io_pressure_loses_to_a_calmer_one_with_a_little_less_room() {
    let pool = pool(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    pool.coordinator.report_load("big", load(20, 0));
    pool.coordinator.report_load("calm", load(0, 0));
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("calm"));
}

#[tokio::test]
async fn cpu_pressure_counts_for_less_than_io_pressure() {
    let pool = pool(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    pool.coordinator.report_load("big", load(0, 6));
    pool.coordinator.report_load("calm", load(0, 0));
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("big"));
}

#[tokio::test]
async fn a_stale_load_reading_does_not_move_a_job() {
    let pool = pool(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    pool.coordinator.report_load("big", load(25, 0));
    pool.clock.advance(5 * 60_000);
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("big"));
}

#[tokio::test]
async fn the_queue_shows_the_score_of_each_node_for_the_head_job() {
    let pool = pool_with(&[("big", size(8, 16)), ("tiny", size(1, 8))], &[], 1);
    pool.coordinator.report_load("big", load(10, 4));
    pool.submit("running", 1);
    pool.tick().await;
    let head = pool.submit("head", 1);
    pool.tick().await;
    assert_eq!(pool.state(head), JobState::Queued);
    let queue = serde_json::to_value(pool.coordinator.queue().await.unwrap()).unwrap();
    let text = queue.to_string();
    assert!(text.contains("\"score\""), "{text}");
    assert!(text.contains("\"io_pct\":10"), "{text}");
}

#[test]
fn the_pool_has_placement_weights_with_the_documented_defaults() {
    let pool = serde_json::to_value(DepotConfig::default().pool).unwrap();
    assert_eq!(pool["placement_io_weight"], 1.0);
    assert_eq!(pool["placement_cpu_weight"], 0.5);
}

#[tokio::test]
async fn a_job_that_only_fits_on_a_node_that_is_out_waits_and_names_it() {
    let pool = pool(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    pool.take_out("mars", "no node label depot.enabled=true").await;
    let job = pool.submit("big", 10);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    let reason = pool.reason(job);
    assert!(
        reason.contains("waits for mars (out: no node label depot.enabled=true)"),
        "{reason}"
    );
    pool.bring_back("mars").await;
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("mars"));
}

#[tokio::test]
async fn a_job_too_big_for_every_node_in_the_roster_is_still_unschedulable() {
    let pool = pool(
        &[("small", size(5, 16)), ("mars", size(12, 64))],
        &["small", "mars"],
    );
    pool.take_out("mars", "no node label depot.enabled=true").await;
    let job = pool.submit("huge", 16);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
}

#[tokio::test]
async fn a_node_outside_the_roster_does_not_keep_a_big_job_waiting() {
    let pool = pool(&[("small", size(5, 16)), ("mars", size(27, 64))], &["small"]);
    pool.take_out("mars", "no node label depot.enabled=true").await;
    let job = pool.submit("big", 10);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
}

#[tokio::test]
async fn a_roster_name_in_another_case_still_holds_a_big_job() {
    let pool = pool(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "MARS"],
    );
    pool.take_out("mars", "no node label depot.enabled=true").await;
    let job = pool.submit("big", 10);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    assert!(pool.reason(job).contains("waits for mars"), "{}", pool.reason(job));
}

#[tokio::test]
async fn a_node_removed_on_purpose_does_not_keep_a_big_job_waiting() {
    let pool = pool(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    pool.take_out("mars", "no node label depot.enabled=true").await;
    let operator = Principal {
        name: "root".into(),
        operator: true,
    };
    let out = NodeChange {
        standing: Standing::Out,
        why: "test".into(),
    };
    pool.coordinator.set_node(&operator, "mars", &out).await.unwrap();
    let job = pool.submit("big", 10);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
}
