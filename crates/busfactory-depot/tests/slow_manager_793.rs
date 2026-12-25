#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{Backend, LABEL_FLEET, LABEL_MANAGED};
use busfactory_depot_core::clock::{FakeClock, SystemClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, Platform, TicketId};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

fn calls_to(api: &Shared, prefix: &str) -> usize {
    api.lock()
        .unwrap()
        .calls
        .iter()
        .filter(|call| call.starts_with(prefix))
        .count()
}

fn slow(api: &Shared, path: &'static str, wait: Duration) {
    docker_api::set_slow(&mut api.lock().unwrap(), vec![(path, wait)]);
}

fn shared() -> Shared {
    Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Default::default()
    }))
}

async fn backend(api: &Shared, call_ms: u64, stale_ms: u64) -> SwarmBackend {
    let address = docker_api::serve(api.clone()).await;
    SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_call_timeout(Duration::from_millis(call_ms))
        .with_stale_limit(Duration::from_millis(stale_ms))
}

async fn rig(call_ms: u64, stale_ms: u64) -> (tempfile::TempDir, Arc<Coordinator>, Shared) {
    let api = shared();
    let swarm = backend(&api, call_ms, stale_ms).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().to_path_buf();
    config.limits.prepull_images = false;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator =
        Coordinator::open(config, None, Arc::new(swarm), Arc::new(SystemClock)).unwrap();
    (dir, coordinator, api)
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn submit(coordinator: &Coordinator, key: &str) -> TicketId {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap();
    coordinator.submit(&alice(), &request).unwrap().ticket_id
}

async fn places_within(
    coordinator: &Coordinator,
    api: &Shared,
    count: usize,
    seconds: u64,
) -> bool {
    let until = std::time::Instant::now() + Duration::from_secs(seconds);
    while std::time::Instant::now() < until {
        let _ = coordinator.reconcile().await;
        if api.lock().unwrap().services.len() >= count {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn a_manager_that_is_steadily_slower_than_the_call_limit_still_places_776() {
    let (_dir, coordinator, api) = rig(150, 600).await;
    coordinator.reconcile().await.unwrap();
    slow(&api, "GET /tasks", Duration::from_millis(250));
    tokio::time::sleep(Duration::from_millis(700)).await;
    submit(&coordinator, "k");
    assert!(places_within(&coordinator, &api, 1, 5).await);
    assert_eq!(api.lock().unwrap().services.len(), 1);
}

#[tokio::test]
async fn a_slow_read_is_never_started_twice_while_it_is_in_flight_776() {
    let (_dir, coordinator, api) = rig(150, 5_000).await;
    coordinator.reconcile().await.unwrap();
    let before = calls_to(&api, "GET /tasks");
    slow(&api, "GET /tasks", Duration::from_millis(400));
    for _ in 0..4 {
        coordinator.reconcile().await.unwrap();
    }
    assert!((1..=2).contains(&(calls_to(&api, "GET /tasks") - before)));
}

#[tokio::test]
async fn the_answer_of_a_read_that_lands_late_is_used_without_a_new_read_776() {
    let api = shared();
    let swarm = backend(&api, 200, 5_000).await;
    swarm.fleet_observation().await.unwrap();
    let warm = calls_to(&api, "GET /nodes");
    slow(&api, "GET /nodes", Duration::from_millis(600));
    swarm.fleet_observation().await.unwrap();
    assert!(calls_to(&api, "GET /nodes") <= warm + 1);
    tokio::time::sleep(Duration::from_millis(550)).await;
    swarm.fleet_observation().await.unwrap();
    assert!(calls_to(&api, "GET /nodes") <= warm + 2);
}

#[tokio::test]
async fn the_age_of_an_answer_counts_from_when_its_read_started_776() {
    let api = shared();
    let swarm = backend(&api, 200, 5_000).await;
    slow(&api, "GET /nodes", Duration::from_millis(600));
    assert!(swarm.buses().await.is_err());
    tokio::time::sleep(Duration::from_millis(450)).await;
    swarm.buses().await.unwrap();
    let stale = swarm.stale_reads();
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].1 >= 600, "{stale:?}");
}

#[tokio::test]
async fn an_answer_that_took_over_ten_seconds_places_when_it_lands_776() {
    let (_dir, coordinator, api) = rig(100, 60_000).await;
    slow(&api, "GET /tasks", Duration::from_millis(10_500));
    submit(&coordinator, "k");
    let began = std::time::Instant::now();
    assert!(places_within(&coordinator, &api, 1, 20).await);
    assert!(
        began.elapsed() >= Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(api.lock().unwrap().services.len(), 1);
}

#[tokio::test]
async fn one_slow_read_does_not_hold_the_other_reads_of_the_pass_776() {
    let api = shared();
    let swarm = backend(&api, 300, 5_000).await;
    swarm.fleet_observation().await.unwrap();
    docker_api::set_slow(
        &mut api.lock().unwrap(),
        vec![
            ("GET /nodes", Duration::from_secs(3)),
            ("GET /services", Duration::from_secs(3)),
            ("GET /tasks", Duration::from_secs(3)),
        ],
    );
    let began = std::time::Instant::now();
    swarm.fleet_observation().await.unwrap();
    assert!(
        began.elapsed() < Duration::from_millis(600),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test]
async fn a_read_that_is_cut_off_never_reads_as_an_empty_list_776() {
    let api = shared();
    let swarm = backend(&api, 100, 2_000).await;
    let mut labels = serde_json::Map::new();
    labels.insert(LABEL_MANAGED.into(), json!("true"));
    labels.insert(LABEL_FLEET.into(), json!("local"));
    api.lock()
        .unwrap()
        .services
        .push(service("depot-local-x-a1", json!(labels)));
    assert_eq!(swarm.fleet_observation().await.unwrap().services.len(), 1);
    slow(&api, "GET /services", Duration::from_secs(30));
    for _ in 0..4 {
        let seen = swarm.fleet_observation().await.unwrap();
        assert_eq!(seen.services.len(), 1);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

#[tokio::test]
async fn a_manager_that_does_not_answer_turns_the_fleet_unhealthy_776() {
    let (_dir, coordinator, api) = rig(100, 400).await;
    coordinator.reconcile().await.unwrap();
    assert!(coordinator.health().backend_healthy);
    slow(&api, "GET /services", Duration::from_secs(30));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(coordinator.reconcile().await.is_err());
    let health = coordinator.health();
    assert!(!health.backend_healthy, "{health:?}");
    let buses = coordinator.buses().await;
    assert!(!buses.backend_healthy, "{:?}", buses.backend_error);
    docker_api::clear_slow(&mut api.lock().unwrap());
    tokio::time::sleep(Duration::from_millis(300)).await;
    coordinator.reconcile().await.unwrap();
    assert!(coordinator.health().backend_healthy);
}

#[tokio::test]
async fn a_removal_is_not_confirmed_from_a_stale_task_list_793() {
    let api = shared();
    let swarm = backend(&api, 150, 5_000).await;
    swarm.fleet_observation().await.unwrap();
    let mut labels = serde_json::Map::new();
    labels.insert(LABEL_MANAGED.into(), json!("true"));
    labels.insert(LABEL_FLEET.into(), json!("local"));
    let gone = service("depot-local-x-a1", json!(labels));
    api.lock().unwrap().tasks = vec![task(&gone, "running", "n1", "")];
    assert!(swarm.remove("depot-local-x-a1").await.is_err());
    swarm.fleet_observation().await.unwrap();
    api.lock().unwrap().tasks.clear();
    swarm.fleet_observation().await.unwrap();
    api.lock().unwrap().tasks = vec![task(&gone, "running", "n1", "")];
    slow(&api, "GET /tasks", Duration::from_secs(3));
    assert!(swarm.remove("depot-local-x-a1").await.is_err());
    assert!(swarm.inspect("depot-local-x-a1").await.is_err());
}

#[test]
fn reload_says_the_call_and_stale_limits_need_a_restart_793() {
    let now = DepotConfig::default();
    let next = DepotConfig::parse(
        "[limits]\ndocker_call_timeout_ms = 20000\nmanager_stale_seconds = 90\n",
    )
    .unwrap();
    let done = now.reloaded(next);
    for key in [
        "limits.docker_call_timeout_ms",
        "limits.manager_stale_seconds",
    ] {
        assert!(
            done.restart_needed.iter().any(|k| k == key),
            "{key}: {:?}",
            done.restart_needed
        );
    }
}

#[test]
fn the_manager_stale_limit_defaults_to_two_and_a_half_minutes_793() {
    assert_eq!(DepotConfig::default().limits.manager_stale_seconds, 150);
}

struct Bus {
    stopped_after: Duration,
    removal: Duration,
    asked: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        tokio::time::sleep(self.stopped_after).await;
        self.asked.lock().unwrap().push("list stopped");
        Ok(vec![Resource {
            id: "c1".into(),
            name: "depot-old".into(),
            bytes: 1 << 20,
            volume: false,
            service: Some("depot-old".into()),
        }])
    }

    async fn remove_container(&self, _id: &str) -> Result<(), String> {
        self.asked.lock().unwrap().push("remove");
        tokio::time::sleep(self.removal).await;
        self.asked.lock().unwrap().push("removed");
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
}

fn janitored(bus: Arc<Bus>) -> (tempfile::TempDir, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.docker_call_timeout_ms = 100;
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let buses: BTreeMap<String, Arc<dyn BusDocker>> =
        [("n1".to_owned(), bus as Arc<dyn BusDocker>)].into();
    coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 5,
            fleet_repos: Vec::new(),
        },
    });
    (dir, coordinator)
}

#[tokio::test(start_paused = true)]
async fn a_list_that_asks_for_sizes_keeps_the_long_limit_793() {
    let bus = Arc::new(Bus {
        stopped_after: Duration::from_secs(20),
        removal: Duration::ZERO,
        asked: Mutex::default(),
    });
    let (_dir, coordinator) = janitored(bus.clone());
    coordinator.cleanup_pass().await;
    assert_eq!(
        *bus.asked.lock().unwrap(),
        ["list stopped", "remove", "removed"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_removal_on_a_bus_does_not_hold_the_pass_793() {
    let bus = Arc::new(Bus {
        stopped_after: Duration::ZERO,
        removal: Duration::from_secs(100),
        asked: Mutex::default(),
    });
    let (_dir, coordinator) = janitored(bus.clone());
    let began = tokio::time::Instant::now();
    coordinator.reconcile().await.unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn the_clean_up_loop_removes_without_the_pass_793() {
    let bus = Arc::new(Bus {
        stopped_after: Duration::ZERO,
        removal: Duration::from_secs(100),
        asked: Mutex::default(),
    });
    let (_dir, coordinator) = janitored(bus.clone());
    let running = coordinator.clone();
    let handle = tokio::spawn(async move { running.run().await });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        bus.asked.lock().unwrap().contains(&"remove"),
        "{:?}",
        bus.asked.lock().unwrap()
    );
    handle.abort();
}

#[tokio::test]
async fn nothing_is_placed_on_a_fallback_list_that_predates_the_last_placement_793() {
    let (_dir, coordinator, api) = rig(150, 5_000).await;
    coordinator.reconcile().await.unwrap();
    submit(&coordinator, "a");
    coordinator.reconcile().await.unwrap();
    assert_eq!(api.lock().unwrap().services.len(), 1);
    slow(&api, "GET /services", Duration::from_millis(600));
    let second = submit(&coordinator, "b");
    coordinator.reconcile().await.unwrap();
    coordinator.reconcile().await.unwrap();
    assert_eq!(api.lock().unwrap().services.len(), 1);
    let reason = coordinator
        .status(&alice(), second)
        .unwrap()
        .reason
        .unwrap_or_default();
    assert!(!reason.contains("an answer from the manager"), "{reason}");
    docker_api::clear_slow(&mut api.lock().unwrap());
    assert!(places_within(&coordinator, &api, 2, 5).await);
}
