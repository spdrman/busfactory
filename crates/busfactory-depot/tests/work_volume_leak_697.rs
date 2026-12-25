#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::Backend;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, ResourceRequest, TripId};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::{json, Value};

const NAME: &str = "depot-local-passenger-1";

fn work_volume(trip: &str) -> Value {
    fleet_volume(&format!("depot-work-{trip}"), "depot.work", "local")
}

fn fleet_volume(name: &str, label: &str, fleet: &str) -> Value {
    json!({
        "Name": name, "Driver": "local", "Mountpoint": "/", "Scope": "local", "Options": {},
        "Labels": {label: "true", "depot.managed": "true", "depot.fleet": fleet},
    })
}

fn labels(trip: TripId) -> Value {
    json!({"depot.managed": "true", "depot.fleet": "local", "depot.trip": trip.to_string()})
}

async fn engine_with(volumes: Vec<Value>) -> (Shared, String) {
    let engine: Shared = Arc::new(Mutex::new(Api {
        volumes,
        ..Api::default()
    }));
    let address = docker_api::serve(engine.clone()).await;
    (engine, address)
}

#[tokio::test]
async fn a_removal_that_stopped_on_the_task_record_drops_the_work_volume_on_a_later_pass_697() {
    let trip = TripId::new();
    let live = service(NAME, labels(trip));
    let mut finished = task(&live, "complete", "n1", "");
    finished["DesiredState"] = json!("shutdown");
    let (engine, engine_address) = engine_with(vec![work_volume(&trip.to_string())]).await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        services: vec![live],
        tasks: vec![finished],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    assert!(backend.remove(NAME).await.is_err());
    assert!(engine.lock().unwrap().removed_volumes.is_empty());

    api.lock().unwrap().tasks.clear();
    backend.settle_work_volumes().await.unwrap();
    assert_eq!(
        engine.lock().unwrap().removed_volumes,
        [format!("depot-work-{trip}")]
    );
}

#[tokio::test]
async fn a_restarted_coordinator_finds_the_work_volume_of_a_finished_passenger_and_drops_it_697() {
    let gone = TripId::new().to_string();
    let running = TripId::new();
    let live = service("depot-local-passenger-2", labels(running));
    let (engine, engine_address) = engine_with(vec![
        work_volume(&gone),
        work_volume(&running.to_string()),
        fleet_volume("depot-keep-local-alice-x", "depot.keep", "local"),
    ])
    .await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        services: vec![live],
        ..Api::default()
    }));
    let address = docker_api::serve(api).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    backend.settle_work_volumes().await.unwrap();
    assert_eq!(
        engine.lock().unwrap().removed_volumes,
        [format!("depot-work-{gone}")]
    );
}

#[tokio::test]
async fn a_finished_volume_of_another_fleet_is_left_alone_697() {
    let ours = TripId::new().to_string();
    let theirs = TripId::new().to_string();
    let (engine, engine_address) = engine_with(vec![
        work_volume(&ours),
        fleet_volume(&format!("depot-work-{theirs}"), "depot.work", "other"),
        json!({"Name": "depot-work-unlabelled", "Driver": "local", "Mountpoint": "/", "Scope": "local", "Options": {}, "Labels": {"depot.work": "true"}}),
    ])
    .await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    backend.settle_work_volumes().await.unwrap();
    assert_eq!(
        engine.lock().unwrap().removed_volumes,
        [format!("depot-work-{ours}")]
    );
}

#[tokio::test]
async fn the_volumes_are_listed_before_the_services_so_a_passenger_starting_in_between_is_seen_697()
{
    let gone = TripId::new().to_string();
    let both: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        volumes: vec![work_volume(&gone)],
        ..Api::default()
    }));
    let address = docker_api::serve(both.clone()).await;
    let backend = SwarmBackend::new(Some(address.clone()), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), address)]);
    backend.settle_work_volumes().await.unwrap();
    let calls = both.lock().unwrap().calls.clone();
    let volumes = calls
        .iter()
        .position(|c| c.starts_with("GET /volumes"))
        .expect("volumes were listed");
    let services = calls
        .iter()
        .position(|c| c.starts_with("GET /services"))
        .expect("services were listed");
    assert!(volumes < services, "{calls:?}");
}

#[tokio::test]
async fn an_engine_that_is_down_is_not_asked_again_on_every_pass_697() {
    let (engine, engine_address) = engine_with(vec![work_volume(&TripId::new().to_string())]).await;
    engine.lock().unwrap().volumes_down = true;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    backend.settle_work_volumes().await.unwrap();
    let asked = engine.lock().unwrap().calls.len();
    assert_eq!(asked, 1);
    for _ in 0..5 {
        backend.settle_work_volumes().await.unwrap();
    }
    assert_eq!(engine.lock().unwrap().calls.len(), asked);
}

#[tokio::test]
async fn a_pass_with_nothing_pending_asks_the_engines_nothing_after_the_first_look_697() {
    let (engine, engine_address) = engine_with(Vec::new()).await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    backend.settle_work_volumes().await.unwrap();
    let asked = (
        api.lock().unwrap().calls.len(),
        engine.lock().unwrap().calls.len(),
    );
    backend.settle_work_volumes().await.unwrap();
    backend.settle_work_volumes().await.unwrap();
    assert_eq!(
        (
            api.lock().unwrap().calls.len(),
            engine.lock().unwrap().calls.len()
        ),
        asked
    );
}

#[tokio::test]
async fn the_coordinator_settles_pending_work_volumes_on_its_passes_697() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
        },
    );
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
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    coordinator
        .submit(
            &Principal {
                name: "alice".into(),
                operator: false,
            },
            &request,
        )
        .unwrap();
    for _ in 0..12 {
        coordinator.reconcile().await.unwrap();
    }
    assert!(backend.work_settles() > 0);
}
