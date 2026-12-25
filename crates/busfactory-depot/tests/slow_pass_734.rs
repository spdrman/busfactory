#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::api::QueueResponse;
use busfactory_depot_core::backend::Backend;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;

const FIVE_MINUTES_AND_A_BIT_MS: u64 = 301_000;

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(budget_ms: u64) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.pass_budget_ms = budget_ms;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

impl Fleet {
    async fn slow_for_five_minutes(&self) -> QueueResponse {
        self.coordinator.reconcile().await.unwrap();
        self.clock.advance(FIVE_MINUTES_AND_A_BIT_MS);
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.queue().await.unwrap()
    }
}

#[tokio::test]
async fn a_slow_health_call_is_named_in_the_warning_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(120));
    let queue = fleet.slow_for_five_minutes().await;
    let slow = queue.slow_pass.clone().unwrap();
    assert!(slow.health_ms >= 120, "{slow:?}");
    assert!(slow.observation_ms < 100, "{slow:?}");
    assert_eq!(slow.slowest_phase.as_deref(), Some("health"));
    assert_eq!(slow.slowest_call.as_deref(), Some("health"));
    assert!(slow.slowest_call_ms.unwrap() >= 120, "{slow:?}");
    let line = queue.slow_passes.clone().unwrap();
    assert!(line.contains("health"), "{line}");
    assert!(line.contains("slowest call"), "{line}");
    assert_eq!(queue.warning(), Some(line));
}

#[tokio::test]
async fn a_slow_observation_is_named_apart_from_health_734() {
    let fleet = fleet(20);
    fleet
        .backend
        .delay("fleet_observation", Duration::from_millis(120));
    let queue = fleet.slow_for_five_minutes().await;
    let slow = queue.slow_pass.clone().unwrap();
    assert!(slow.observation_ms >= 120, "{slow:?}");
    assert!(slow.health_ms < 100, "{slow:?}");
    assert_eq!(slow.slowest_phase.as_deref(), Some("observation"));
    assert_eq!(slow.slowest_call.as_deref(), Some("fleet_observation"));
    assert!(queue.slow_passes.unwrap().contains("fleet_observation"));
}

#[tokio::test]
async fn the_warning_carries_the_pass_duration_and_every_timed_part_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(120));
    let slow = fleet.slow_for_five_minutes().await.slow_pass.unwrap();
    assert!(slow.duration_ms >= slow.health_ms, "{slow:?}");
    assert!(
        slow.duration_ms >= slow.lock_ms + slow.health_ms + slow.observation_ms,
        "{slow:?}"
    );
}

#[tokio::test]
async fn a_pass_inside_its_budget_carries_no_detail_734() {
    let fleet = fleet(600_000);
    let queue = fleet.slow_for_five_minutes().await;
    assert_eq!(queue.slow_pass, None);
    assert_eq!(queue.slow_passes, None);
}

#[tokio::test]
async fn the_detail_goes_when_the_pass_is_fast_again_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(120));
    assert!(fleet.slow_for_five_minutes().await.slow_pass.is_some());
    fleet.backend.delay("health", Duration::ZERO);
    fleet.coordinator.reconcile().await.unwrap();
    let queue = fleet.coordinator.queue().await.unwrap();
    assert_eq!(queue.slow_pass, None);
    assert_eq!(queue.slow_passes, None);
}

#[tokio::test]
async fn a_call_that_was_slow_in_an_earlier_pass_is_not_blamed_on_a_later_one_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(120));
    fleet.coordinator.reconcile().await.unwrap();
    fleet.backend.delay("health", Duration::ZERO);
    fleet
        .backend
        .delay("fleet_observation", Duration::from_millis(60));
    let slow = fleet.slow_for_five_minutes().await.slow_pass.unwrap();
    assert_eq!(
        slow.slowest_call.as_deref(),
        Some("fleet_observation"),
        "{slow:?}"
    );
}

#[tokio::test]
async fn the_detail_is_part_of_the_queue_json_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(120));
    let queue = fleet.slow_for_five_minutes().await;
    let json = serde_json::to_value(&queue).unwrap();
    assert!(
        json["slow_pass"]["health_ms"].as_u64().unwrap() >= 120,
        "{json}"
    );
    assert_eq!(json["slow_pass"]["slowest_call"], "health");
    let back: QueueResponse = serde_json::from_value(json).unwrap();
    assert_eq!(back, queue);
}

#[tokio::test]
async fn a_slow_call_made_between_two_passes_is_not_blamed_on_the_next_one_734() {
    let fleet = fleet(20);
    fleet.coordinator.reconcile().await.unwrap();
    fleet.clock.advance(FIVE_MINUTES_AND_A_BIT_MS);
    fleet
        .backend
        .delay("fleet_observation", Duration::from_millis(60));
    fleet.coordinator.reconcile().await.unwrap();
    fleet.clock.advance(FIVE_MINUTES_AND_A_BIT_MS);
    fleet.backend.delay("health", Duration::from_millis(120));
    fleet.backend.health().await.unwrap();
    fleet.backend.delay("health", Duration::ZERO);
    fleet.coordinator.reconcile().await.unwrap();
    let slow = fleet.coordinator.queue().await.unwrap().slow_pass.unwrap();
    assert_eq!(
        slow.slowest_call.as_deref(),
        Some("fleet_observation"),
        "{slow:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_that_waits_for_another_names_the_tick_lock_734() {
    let fleet = fleet(20);
    fleet.backend.delay("health", Duration::from_millis(30));
    fleet.slow_for_five_minutes().await;
    fleet.backend.delay("health", Duration::from_millis(400));
    let first = fleet.coordinator.clone();
    let first = tokio::spawn(async move { first.reconcile().await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    fleet.backend.delay("health", Duration::from_millis(1));
    fleet.coordinator.reconcile().await.unwrap();
    first.await.unwrap().unwrap();
    let slow = fleet.coordinator.queue().await.unwrap().slow_pass.unwrap();
    assert!(slow.lock_ms >= 100, "{slow:?}");
    assert!(slow.health_ms < 100, "{slow:?}");
    assert_eq!(slow.slowest_phase.as_deref(), Some("lock"), "{slow:?}");
}

async fn engine(delays: &[(&'static str, u64)]) -> SwarmBackend {
    let service = docker_api::service(
        "depot-local-passenger",
        serde_json::json!({"depot.managed": "true", "depot.fleet": "local"}),
    );
    let api: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api {
        swarm_active: true,
        buses: vec![docker_api::bus("n1", 4, 8)],
        services: vec![service],
        delays: delays
            .iter()
            .map(|(call, ms)| (*call, Duration::from_millis(*ms)))
            .collect(),
        ..Default::default()
    }));
    let address = docker_api::serve(api).await;
    SwarmBackend::new(Some(address), "local", "depot.enabled=true")
}

#[tokio::test]
async fn the_docker_call_that_took_the_time_is_named_and_forgotten_once_read_734() {
    for (path, name) in [
        ("GET /info", "docker info"),
        ("GET /nodes", "list buses"),
        ("GET /services", "list services"),
        ("GET /tasks", "list tasks"),
    ] {
        let backend = engine(&[(path, 150)]).await;
        backend.fleet_observation().await.unwrap();
        let (call, ms) = backend.take_slowest_call().unwrap();
        assert_eq!(call, name);
        assert!(ms >= 150, "{call} {ms}");
        assert_eq!(backend.take_slowest_call(), None);
    }
}

#[tokio::test]
async fn a_slow_service_removal_is_named_too_734() {
    let backend = engine(&[("DELETE /services", 150)]).await;
    backend.remove("depot-local-passenger").await.unwrap();
    let (call, ms) = backend.take_slowest_call().unwrap();
    assert_eq!(call, "remove service");
    assert!(ms >= 150, "{ms}");
}
