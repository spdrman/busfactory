use std::sync::Arc;
use std::time::Duration;

use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::api::QueueResponse;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake::FakeBackend;

const FIVE_MINUTES_AND_A_BIT_MS: u64 = 301_000;

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(budget_ms: u64) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.pass_budget_ms = budget_ms;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Pool {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

impl Pool {
    async fn slow_for_five_minutes(&self) -> QueueResponse {
        self.coordinator.reconcile().await.unwrap();
        self.clock.advance(FIVE_MINUTES_AND_A_BIT_MS);
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.queue().await.unwrap()
    }
}

#[tokio::test]
async fn a_slow_health_call_is_named_in_the_warning_734() {
    let pool = pool(20);
    pool.backend.delay("health", Duration::from_millis(120));
    let queue = pool.slow_for_five_minutes().await;
    let slow = queue.slow_pass.clone().unwrap();
    assert!(slow.health_ms >= 120, "{slow:?}");
    assert!(slow.snapshot_ms < 100, "{slow:?}");
    assert_eq!(slow.slowest_phase.as_deref(), Some("health"));
    assert_eq!(slow.slowest_call.as_deref(), Some("health"));
    assert!(slow.slowest_call_ms.unwrap() >= 120, "{slow:?}");
    let line = queue.slow_passes.clone().unwrap();
    assert!(line.contains("health"), "{line}");
    assert!(line.contains("slowest call"), "{line}");
    assert_eq!(queue.warning(), Some(line));
}

#[tokio::test]
async fn a_slow_snapshot_is_named_apart_from_health_734() {
    let pool = pool(20);
    pool.backend.delay("snapshot", Duration::from_millis(120));
    let queue = pool.slow_for_five_minutes().await;
    let slow = queue.slow_pass.clone().unwrap();
    assert!(slow.snapshot_ms >= 120, "{slow:?}");
    assert!(slow.health_ms < 100, "{slow:?}");
    assert_eq!(slow.slowest_phase.as_deref(), Some("snapshot"));
    assert_eq!(slow.slowest_call.as_deref(), Some("snapshot"));
    assert!(queue.slow_passes.unwrap().contains("snapshot"));
}

#[tokio::test]
async fn the_warning_carries_the_pass_duration_and_every_timed_part_734() {
    let pool = pool(20);
    pool.backend.delay("health", Duration::from_millis(120));
    let slow = pool.slow_for_five_minutes().await.slow_pass.unwrap();
    assert!(slow.duration_ms >= slow.health_ms, "{slow:?}");
    assert!(slow.duration_ms >= slow.lock_ms + slow.health_ms + slow.snapshot_ms, "{slow:?}");
}

#[tokio::test]
async fn a_pass_inside_its_budget_carries_no_detail_734() {
    let pool = pool(600_000);
    let queue = pool.slow_for_five_minutes().await;
    assert_eq!(queue.slow_pass, None);
    assert_eq!(queue.slow_passes, None);
}

#[tokio::test]
async fn the_detail_goes_when_the_pass_is_fast_again_734() {
    let pool = pool(20);
    pool.backend.delay("health", Duration::from_millis(120));
    assert!(pool.slow_for_five_minutes().await.slow_pass.is_some());
    pool.backend.delay("health", Duration::ZERO);
    pool.coordinator.reconcile().await.unwrap();
    let queue = pool.coordinator.queue().await.unwrap();
    assert_eq!(queue.slow_pass, None);
    assert_eq!(queue.slow_passes, None);
}

#[tokio::test]
async fn a_call_that_was_slow_in_an_earlier_pass_is_not_blamed_on_a_later_one_734() {
    let pool = pool(20);
    pool.backend.delay("health", Duration::from_millis(120));
    pool.coordinator.reconcile().await.unwrap();
    pool.backend.delay("health", Duration::ZERO);
    pool.backend.delay("snapshot", Duration::from_millis(60));
    let slow = pool.slow_for_five_minutes().await.slow_pass.unwrap();
    assert_eq!(slow.slowest_call.as_deref(), Some("snapshot"), "{slow:?}");
}

#[tokio::test]
async fn the_detail_is_part_of_the_queue_json_734() {
    let pool = pool(20);
    pool.backend.delay("health", Duration::from_millis(120));
    let queue = pool.slow_for_five_minutes().await;
    let json = serde_json::to_value(&queue).unwrap();
    assert!(json["slow_pass"]["health_ms"].as_u64().unwrap() >= 120, "{json}");
    assert_eq!(json["slow_pass"]["slowest_call"], "health");
    let back: QueueResponse = serde_json::from_value(json).unwrap();
    assert_eq!(back, queue);
}
