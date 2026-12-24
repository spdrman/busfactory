use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::worker::NodeLoad;
use busfactory_depot_core::{JobId, JobState, ResourceRequest};
use rusqlite::Connection;
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const URL: &str = "https://coordinator.local:8787";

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

fn load(io_pct: u32) -> NodeLoad {
    NodeLoad {
        cpu_pct: 0,
        io_pct,
        memory_pct: 1,
        load1_x100: 100,
        cpu_busy_pct: None,
    }
}

struct Pool {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(engines: &[&str], extra: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker("big", size(8, 16));
    backend.add_worker("calm", size(6, 12));
    let table: Vec<String> = engines
        .iter()
        .map(|n| format!("{n} = \"tcp://127.0.0.1:1\""))
        .collect();
    let mut config = DepotConfig::parse(&format!(
        "[pool]\nnode_engines = {{ {} }}\n{extra}",
        table.join(", ")
    ))
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.worker_url = Some(URL.into());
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
        dir,
        clock,
        backend,
        coordinator,
    }
}

impl Pool {
    fn submit(&self, id: &str, cpus: u64, extra: Value) -> JobId {
        let mut body = json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": id,
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.coordinator
            .submit(&alice(), &serde_json::from_value(body).unwrap())
            .unwrap()
            .job_id
    }

    fn keyed(&self, id: &str, key: &str) -> JobId {
        self.submit(id, 1, json!({"cache_key": key}))
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    fn placed_on(&self, job: JobId) -> Option<String> {
        self.status(job).attempt.worker_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    async fn end(&self, job: JobId) {
        self.coordinator.cancel(&alice(), job).unwrap();
        self.tick().await;
    }

    fn copies(&self) -> Vec<(String, String, bool)> {
        Connection::open(self.dir.path().join("state").join("journal.sqlite"))
            .unwrap()
            .prepare("SELECT key, node, doomed FROM cache_key_nodes ORDER BY key, node")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

async fn holder_is_big(pool: &Pool) {
    let first = pool.keyed("first", "feature-x");
    pool.tick().await;
    assert_eq!(pool.placed_on(first).as_deref(), Some("big"));
    pool.end(first).await;
}

#[tokio::test]
async fn the_node_that_holds_the_volume_wins_over_a_better_scored_one_697() {
    let pool = pool(&["big", "calm"], "");
    holder_is_big(&pool).await;
    pool.coordinator.report_load("big", load(25));
    pool.coordinator.report_load("calm", load(0));
    let unkeyed = pool.submit("plain", 1, json!({}));
    pool.tick().await;
    pool.clock.advance(30_000);
    pool.coordinator.report_load("big", load(25));
    pool.coordinator.report_load("calm", load(0));
    let again = pool.keyed("again", "feature-x");
    let other_key = pool.keyed("other", "feature-y");
    pool.tick().await;
    assert_eq!(pool.placed_on(unkeyed).as_deref(), Some("calm"));
    assert_eq!(pool.placed_on(other_key).as_deref(), Some("calm"));
    assert_eq!(pool.placed_on(again).as_deref(), Some("big"));
}

#[tokio::test]
async fn a_full_holder_is_waited_for_and_then_the_job_starts_cold_elsewhere_and_the_holder_moves_697(
) {
    let pool = pool(&["big", "calm"], "");
    holder_is_big(&pool).await;
    let filler = pool.submit("filler", 8, json!({}));
    pool.tick().await;
    assert_eq!(pool.placed_on(filler).as_deref(), Some("big"));
    let waiting = pool.keyed("again", "feature-x");
    pool.tick().await;
    let status = pool.status(waiting);
    assert_eq!(status.state, JobState::Queued);
    let reason = status.reason.unwrap_or_default();
    assert!(
        reason.contains("big") && reason.contains("cache"),
        "{reason}"
    );
    pool.clock.advance(119_000);
    pool.tick().await;
    assert_eq!(pool.status(waiting).state, JobState::Queued);
    pool.clock.advance(2_000);
    pool.tick().await;
    assert_eq!(pool.placed_on(waiting).as_deref(), Some("calm"));
    assert_eq!(
        pool.copies(),
        [
            ("feature-x".to_string(), "big".to_string(), true),
            ("feature-x".to_string(), "calm".to_string(), false),
        ]
    );
}

#[tokio::test]
async fn the_wait_for_a_full_holder_is_configurable_697() {
    let pool = pool(&["big", "calm"], "[cache]\naffinity_wait_seconds = 30\n");
    holder_is_big(&pool).await;
    pool.submit("filler", 8, json!({}));
    pool.tick().await;
    let waiting = pool.keyed("again", "feature-x");
    pool.tick().await;
    pool.clock.advance(31_000);
    pool.tick().await;
    assert_eq!(pool.placed_on(waiting).as_deref(), Some("calm"));
}

#[tokio::test]
async fn an_out_holder_means_a_cold_start_at_once_and_never_unschedulable_697() {
    let pool = pool(&["big", "calm"], "");
    holder_is_big(&pool).await;
    pool.backend
        .set_availability("big", busfactory_depot_core::worker::Availability::Draining);
    let job = pool.keyed("again", "feature-x");
    pool.tick().await;
    assert_eq!(
        pool.placed_on(job).as_deref(),
        Some("calm"),
        "{:?}",
        pool.status(job).reason
    );
}

#[tokio::test]
async fn an_automatic_retry_still_avoids_the_node_that_failed_even_when_it_holds_the_volume_697() {
    let pool = pool(&["big", "calm"], "");
    let job = pool.submit(
        "again",
        1,
        json!({"cache_key": "feature-x", "retries": 1, "retry_on_timeout": true}),
    );
    pool.tick().await;
    assert_eq!(pool.placed_on(job).as_deref(), Some("big"));
    pool.clock.advance(2_500_000);
    pool.tick().await;
    pool.clock.advance(600_000);
    pool.tick().await;
    let status = pool.status(job);
    assert_eq!(
        status.attempt.number, 2,
        "{:?} {:?}",
        status.state, status.reason
    );
    assert_eq!(status.attempt.worker_id.as_deref(), Some("calm"));
}

#[tokio::test]
async fn a_node_without_an_engine_address_never_becomes_the_holder_697() {
    let pool = pool(&["calm"], "");
    let first = pool.keyed("first", "feature-x");
    pool.tick().await;
    assert_eq!(pool.placed_on(first).as_deref(), Some("big"));
    assert!(pool.copies().is_empty());
    pool.end(first).await;
    pool.coordinator.report_load("big", load(25));
    let again = pool.keyed("again", "feature-x");
    pool.tick().await;
    assert_eq!(pool.placed_on(again).as_deref(), Some("calm"));
    assert_eq!(pool.copies().len(), 1);
}
