#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::TripId;
use docker_api::{bus, service, task, Api, Shared};
use serde_json::{json, Value};

const NAME: &str = "depot-local-passenger-1";

fn holder(id: &str, volume: &str, fleet: &str) -> Value {
    json!({
        "Id": id,
        "Config": {"Labels": {"depot.managed": "true", "depot.fleet": fleet}},
        "Mounts": [{"Type": "volume", "Name": volume}],
    })
}

async fn finished_trip_with(holders: Vec<Value>) -> (SwarmDriver, Shared, Shared, String) {
    let trip = TripId::new();
    let volume = format!("depot-work-{trip}");
    let live = service(
        NAME,
        json!({"depot.managed": "true", "depot.fleet": "local", "depot.trip": trip.to_string()}),
    );
    let mut finished = task(&live, "complete", "n1", "");
    finished["DesiredState"] = json!("shutdown");
    let engine: Shared = Arc::new(Mutex::new(Api {
        volumes: vec![json!({
            "Name": volume, "Driver": "local", "Mountpoint": "/", "Scope": "local", "Options": {},
            "Labels": {"depot.work": "true", "depot.managed": "true", "depot.fleet": "local"},
        })],
        containers: holders,
        ..Api::default()
    }));
    let engine_address = docker_api::serve(engine.clone()).await;
    let manager: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        services: vec![live],
        tasks: vec![finished],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(manager.clone()).await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    (swarm, manager, engine, volume)
}

#[tokio::test]
async fn a_finished_trip_whose_container_holds_its_volume_has_no_stuck_removal_after_two_passes_823(
) {
    let (swarm, manager, engine, volume) =
        finished_trip_with(vec![holder("c1", "PLACEHOLDER", "local")]).await;
    engine.lock().unwrap().containers[0]["Mounts"] = json!([{"Type": "volume", "Name": volume}]);
    assert!(swarm.stop(NAME).await.is_err());
    manager.lock().unwrap().tasks.clear();
    let second = swarm.stop(NAME).await;
    assert!(
        second.is_ok(),
        "the second pass still has a stuck removal: {second:?}"
    );
    let engine = engine.lock().unwrap();
    assert_eq!(engine.removed_volumes, [volume]);
    assert!(
        engine
            .removed_containers
            .iter()
            .any(|c| c.starts_with("c1?")),
        "{:?}",
        engine.removed_containers
    );
}

#[tokio::test]
async fn a_holder_of_another_fleet_is_left_alone_and_named_in_the_error_823() {
    let (swarm, manager, engine, volume) =
        finished_trip_with(vec![holder("c9", "PLACEHOLDER", "other")]).await;
    engine.lock().unwrap().containers[0]["Mounts"] = json!([{"Type": "volume", "Name": volume}]);
    assert!(swarm.stop(NAME).await.is_err());
    manager.lock().unwrap().tasks.clear();
    let held = swarm.stop(NAME).await.unwrap_err();
    assert!(
        held.message.contains("n1") && held.message.contains("c9"),
        "the error does not name the bus and the container: {}",
        held.message
    );
    let engine = engine.lock().unwrap();
    assert!(engine.removed_containers.is_empty());
    assert!(engine.removed_volumes.is_empty());
}
