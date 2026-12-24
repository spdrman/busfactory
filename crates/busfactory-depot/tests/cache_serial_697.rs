use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobId, JobRequest, JobState, ResourceRequest};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn person(name: &str) -> Principal {
    Principal {
        name: name.into(),
        operator: false,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(ceiling: u32) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.pool.max_outstanding_services = ceiling;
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

fn job(id: &str, cpus: u64, extra: Value) -> JobRequest {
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
    serde_json::from_value(body).unwrap()
}

impl Pool {
    fn submit(&self, who: &str, id: &str, cpus: u64, extra: Value) -> JobId {
        self.coordinator
            .submit(&person(who), &job(id, cpus, extra))
            .unwrap()
            .job_id
    }

    fn keyed(&self, id: &str, key: &str) -> JobId {
        self.submit("alice", id, 1, json!({"cache_key": key}))
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        self.coordinator.status(&person("alice"), job).unwrap()
    }

    fn state(&self, job: JobId) -> JobState {
        self.status(job).state
    }

    fn name(&self, job: JobId) -> String {
        service_name("local", job, self.status(job).attempt.number)
    }

    async fn ticks(&self) {
        for _ in 0..4 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn waits_for(&self, job: JobId, other: JobId, key: &str) -> bool {
        let status = self.status(job);
        let reason = status.reason.unwrap_or_default();
        status.state == JobState::Queued
            && reason.contains(&format!("waits for job {other} on cache key {key}"))
    }
}

#[tokio::test]
async fn the_second_job_on_a_key_waits_and_says_which_job_it_waits_for_697() {
    let pool = pool(32);
    let first = pool.keyed("a", "feature-x");
    let second = pool.keyed("b", "feature-x");
    pool.ticks().await;
    assert_ne!(pool.state(first), JobState::Queued);
    assert!(
        pool.waits_for(second, first, "feature-x"),
        "{:?}",
        pool.status(second).reason
    );
    assert_eq!(pool.backend.creates(), 1);
}

#[tokio::test]
async fn other_keys_no_key_and_other_principals_run_together_697() {
    let pool = pool(32);
    pool.keyed("a", "feature-x");
    pool.keyed("b", "feature-y");
    pool.submit("alice", "c", 1, json!({}));
    pool.submit("bob", "d", 1, json!({"cache_key": "feature-x"}));
    pool.ticks().await;
    assert_eq!(pool.backend.creates(), 4);
}

#[tokio::test]
async fn the_next_job_starts_only_after_the_removal_of_the_first_is_confirmed_697() {
    let pool = pool(32);
    let first = pool.keyed("a", "feature-x");
    let second = pool.keyed("b", "feature-x");
    pool.ticks().await;
    let name = pool.name(first);
    pool.backend.stick_removal(&name);
    pool.clock.advance(601_000);
    pool.ticks().await;
    assert_eq!(pool.state(first), JobState::Running);
    assert!(
        pool.waits_for(second, first, "feature-x"),
        "{:?}",
        pool.status(second).reason
    );
    assert_eq!(pool.backend.creates(), 1);
    pool.backend.unstick_removal(&name);
    pool.clock.advance(120_000);
    pool.ticks().await;
    assert_eq!(pool.state(first), JobState::TimedOut);
    assert_ne!(pool.state(second), JobState::Queued);
    assert_eq!(pool.backend.creates(), 2);
}

#[tokio::test]
async fn a_high_priority_job_jumps_a_normal_one_on_the_same_key_697() {
    let pool = pool(32);
    let running = pool.keyed("a", "feature-x");
    pool.ticks().await;
    let normal = pool.keyed("b", "feature-x");
    let high = pool.submit(
        "alice",
        "c",
        1,
        json!({"cache_key": "feature-x", "priority": "high"}),
    );
    pool.ticks().await;
    pool.backend.finish(&pool.name(running), 0);
    pool.ticks().await;
    assert_ne!(pool.state(high), JobState::Queued);
    assert!(
        pool.waits_for(normal, high, "feature-x"),
        "{:?}",
        pool.status(normal).reason
    );
}

#[tokio::test]
async fn jobs_on_a_key_keep_their_submission_order_even_when_the_first_has_no_room_697() {
    let pool = pool(32);
    pool.submit("alice", "big", 3, json!({}));
    let wide = pool.submit("alice", "wide", 3, json!({"cache_key": "feature-x"}));
    let small = pool.keyed("small", "feature-x");
    pool.ticks().await;
    assert_eq!(pool.state(wide), JobState::Queued);
    assert!(
        pool.waits_for(small, wide, "feature-x"),
        "{:?}",
        pool.status(small).reason
    );
}

#[tokio::test]
async fn a_job_blocked_on_its_key_holds_no_service_slot_697() {
    let pool = pool(2);
    let first = pool.keyed("a", "feature-x");
    let blocked = pool.keyed("b", "feature-x");
    let free = pool.submit("alice", "c", 1, json!({}));
    pool.ticks().await;
    assert_ne!(pool.state(first), JobState::Queued);
    assert!(pool.waits_for(blocked, first, "feature-x"));
    assert_ne!(pool.state(free), JobState::Queued);
}

#[tokio::test]
async fn a_job_blocked_on_its_key_sets_no_backfill_barrier_697() {
    let pool = pool(32);
    let first = pool.submit("alice", "a", 2, json!({"cache_key": "feature-x"}));
    let blocked = pool.submit("alice", "b", 4, json!({"cache_key": "feature-x"}));
    let backfill = pool.submit("alice", "c", 1, json!({"execution_timeout_seconds": 7200}));
    pool.ticks().await;
    assert_ne!(pool.state(first), JobState::Queued);
    assert!(
        pool.waits_for(blocked, first, "feature-x"),
        "{:?}",
        pool.status(blocked).reason
    );
    assert_ne!(
        pool.state(backfill),
        JobState::Queued,
        "{:?}",
        pool.status(backfill).reason
    );
}

#[tokio::test]
async fn the_queue_timeout_still_ends_a_job_that_waits_for_its_key_697() {
    let pool = pool(32);
    let first = pool.keyed("a", "feature-x");
    let waiting = pool.submit(
        "alice",
        "b",
        1,
        json!({"cache_key": "feature-x", "queue_timeout_seconds": 20}),
    );
    pool.ticks().await;
    assert!(pool.waits_for(waiting, first, "feature-x"));
    pool.clock.advance(21_000);
    pool.ticks().await;
    assert_eq!(pool.state(waiting), JobState::TimedOut);
    assert_ne!(pool.state(first), JobState::TimedOut);
}
