#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;
#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::clock::{Clock, FakeClock, SystemClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{Driver, DriverErrorKind, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    PassengerRequest, PassengerState, Platform, ResourceRequest, TicketId, TripId,
};
use docker_api::{bus, task, Api, Shared};
use serde_json::json;

const LIMIT_MS: u64 = 100;
const GIB: u64 = 1 << 30;

fn lock(api: &Shared) -> MutexGuard<'_, Api> {
    api.lock().unwrap()
}

async fn engine(stale_ms: u64) -> (SwarmDriver, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_call_timeout(Duration::from_millis(LIMIT_MS))
        .with_stale_limit(Duration::from_millis(stale_ms));
    (backend, api)
}

fn slow(api: &Shared, path: &'static str) {
    docker_api::set_slow(&mut lock(api), vec![(path, Duration::from_secs(3))]);
}

#[tokio::test]
async fn a_slow_read_goes_on_with_the_last_answer_and_says_how_old_it_is_776() {
    let (backend, api) = engine(5_000).await;
    let first = backend.buses().await.unwrap();
    assert!(backend.readings().stale_reads.is_empty());
    docker_api::set_slow(
        &mut lock(&api),
        vec![("GET /nodes", Duration::from_millis(300))],
    );
    let second = backend.buses().await.unwrap();
    assert_eq!(
        first.iter().map(|b| b.id.clone()).collect::<Vec<_>>(),
        second.iter().map(|b| b.id.clone()).collect::<Vec<_>>()
    );
    let stale = backend.readings().stale_reads;
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert_eq!(stale[0].0, "list buses");
    assert!(stale[0].1 < 5_000, "{stale:?}");
    docker_api::clear_slow(&mut lock(&api));
    tokio::time::sleep(Duration::from_millis(330)).await;
    backend.buses().await.unwrap();
    assert!(backend.readings().stale_reads.is_empty());
}

#[tokio::test]
async fn every_read_of_the_fleet_observation_can_be_stale_776() {
    for (path, call) in [
        ("GET /info", "docker info"),
        ("GET /nodes", "list buses"),
        ("GET /services", "list services"),
        ("GET /tasks", "list tasks"),
    ] {
        let (backend, api) = engine(5_000).await;
        backend.fleet().await.unwrap();
        slow(&api, path);
        let observation = backend.fleet().await;
        assert!(observation.is_ok(), "{call}: {observation:?}");
        let stale = backend.readings().stale_reads;
        assert_eq!(
            stale.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(),
            [call]
        );
    }
}

#[tokio::test]
async fn the_manager_is_unhealthy_only_when_no_answer_came_for_the_stale_limit_776() {
    let (backend, api) = engine(300).await;
    backend.health().await.unwrap();
    slow(&api, "GET /info");
    backend.health().await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let e = backend.health().await.unwrap_err();
    assert!(e.message.contains("docker info"), "{}", e.message);
    assert!(e.message.contains("100 ms"), "{}", e.message);
}

#[tokio::test]
async fn a_failure_that_is_not_a_timeout_is_never_papered_over_776() {
    let (backend, api) = engine(5_000).await;
    backend.health().await.unwrap();
    lock(&api).swarm_active = false;
    let e = backend.health().await.unwrap_err();
    assert_eq!(e.kind, DriverErrorKind::Unavailable);
    assert!(backend.readings().stale_reads.is_empty());
}

#[test]
fn the_manager_stale_limit_defaults_to_two_and_a_half_minutes_and_cannot_be_zero_776() {
    assert_eq!(DepotConfig::default().limits.manager_stale_seconds, 150);
    let set = DepotConfig::parse("[limits]\nmanager_stale_seconds = 12\n").unwrap();
    assert_eq!(set.limits.manager_stale_seconds, 12);
    assert!(DepotConfig::parse("[limits]\nmanager_stale_seconds = 0\n").is_err());
}

#[tokio::test]
async fn nothing_is_placed_on_a_fallback_answer_whatever_its_age_776() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    let passenger = fleet.submit("a", 1);
    fleet.backend.set_stale_reads(&[("list buses", 12_000)]);
    fleet.tick().await;
    fleet.tick().await;
    assert_ne!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 0);
    fleet.backend.set_stale_reads(&[("list buses", 4_000)]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.backend.creates(), 0);
    fleet.backend.set_stale_reads(&[]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 1);
}

#[tokio::test]
async fn a_passenger_missing_from_a_list_that_started_before_its_create_is_not_judged_gone_776() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    let name = fleet.backend.list_owned().await.unwrap()[0].name.clone();
    fleet.backend.stop(&name).await.unwrap();
    fleet.backend.set_not_yet_listed(&[&name]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    fleet.backend.set_not_yet_listed(&[]);
    fleet.backend.set_stale_reads(&[("list services", 3_000)]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn the_status_names_the_stale_reads_and_their_age_776() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    assert!(fleet
        .coordinator
        .fleet_status()
        .await
        .stale_reads
        .is_empty());
    fleet.backend.set_stale_reads(&[("list buses", 4_000)]);
    fleet.tick().await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.stale_reads, ["list buses 4 s old"]);
    assert!(
        status.render().contains("stale reads list buses 4 s old"),
        "{}",
        status.render()
    );
}

#[tokio::test]
async fn a_create_whose_answer_was_lost_never_starts_the_passenger_twice_with_stale_reads_776() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    let passenger = fleet.submit("a", 1);
    fleet.backend.fail_next_create(DriverErrorKind::Ambiguous);
    fleet.tick().await;
    fleet.backend.set_stale_reads(&[("list services", 2_000)]);
    for _ in 0..3 {
        fleet.tick().await;
    }
    assert_eq!(fleet.backend.creates(), 1);
    assert_eq!(fleet.backend.list_owned().await.unwrap().len(), 1);
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

fn spec() -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["cargo".into(), "test".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB,
        },
        pids_limit: 512,
        platform: Platform::default(),
        bus: None,
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    }
}

async fn coordinated(
    dir: &std::path::Path,
    address: &str,
    clock: Arc<dyn Clock>,
) -> Arc<Coordinator> {
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.to_path_buf();
    config.limits.prepull_images = false;
    config.limits.docker_call_timeout_ms = 150;
    config.images.insert(
        "rust".into(),
        Image {
            reference: spec().image,
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let backend = SwarmDriver::new(Some(address.to_string()), "local", "depot.enabled=true")
        .with_call_timeout(Duration::from_millis(150));
    Coordinator::open(config, None, Arc::new(backend), clock).unwrap()
}

#[tokio::test]
async fn a_create_that_landed_but_answered_late_is_found_and_not_repeated_776() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        late: vec![("POST /services/create", Duration::from_secs(3))],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinated(dir.path(), &address, Arc::new(SystemClock)).await;
    let alice = Principal {
        name: "alice".into(),
        operator: false,
    };
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let passenger = coordinator.submit(&alice, &request).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    assert_eq!(lock(&api).services.len(), 1);
    lock(&api).late.clear();
    let made = lock(&api).services[0].clone();
    lock(&api).tasks = vec![task(&made, "running", "n1", "")];
    for _ in 0..3 {
        coordinator.reconcile().await.unwrap();
    }
    assert_eq!(lock(&api).services.len(), 1);
    assert_eq!(
        coordinator.status(&alice, passenger).unwrap().state,
        PassengerState::Running
    );
}

struct Bus {
    removed: Mutex<Vec<String>>,
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(vec![ImageInfo {
            id: "old".into(),
            tags: vec!["registry.local/depot-rust:old".into()],
            digests: Vec::new(),
            size: 1 << 30,
            created: 1,
            last_used: None,
            in_use: false,
        }])
    }

    async fn remove_image(&self, id: &str) -> Result<(), String> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        self.removed.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test(start_paused = true)]
async fn a_removal_on_a_bus_keeps_the_long_limit_while_a_read_has_the_short_one_776() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.docker_call_timeout_ms = LIMIT_MS;
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let bus = Arc::new(Bus {
        removed: Mutex::default(),
    });
    coordinator.set_janitor(Janitor {
        buses: [("n1".to_owned(), bus.clone() as Arc<dyn BusDocker>)].into(),
        policy: Policy {
            approved: Vec::new(),
            keep_last: 0,
            fleet_repos: vec!["registry.local/depot-rust".into()],
        },
    });
    coordinator.cleanup_pass().await;
    assert_eq!(*bus.removed.lock().unwrap(), ["old"]);
}
