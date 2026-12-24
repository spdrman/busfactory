#[path = "common/docker_api.rs"]
mod docker_api;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use busfactory_depot::cleanup::after_task;
use busfactory_depot::cleanup_docker::connect;
use docker_api::{Api, Shared};
use serde_json::json;

const SERVICE: &str = "depot-local-j1-1";

fn container(id: &str, service: &str, volume: &str) -> serde_json::Value {
    json!({
        "Id": id,
        "Names": [format!("/{id}")],
        "Labels": {"com.docker.swarm.service.name": service},
        "Mounts": [{"Name": volume, "Type": "volume"}],
        "SizeRw": 0
    })
}

#[tokio::test]
async fn the_clean_up_after_a_task_removes_the_work_volume_its_container_mounted() {
    let api: Shared = Arc::new(Mutex::new(Api {
        containers: vec![container("c1", SERVICE, "depot-work-a1")],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let node = connect(&BTreeMap::from([("n1".to_string(), address)]), "local")
        .unwrap()
        .remove("n1")
        .unwrap();
    after_task(node.as_ref(), SERVICE).await.unwrap();
    assert_eq!(api.lock().unwrap().removed_volumes, ["depot-work-a1"]);
}

#[tokio::test]
async fn the_clean_up_leaves_volumes_that_are_not_work_volumes() {
    let api: Shared = Arc::new(Mutex::new(Api {
        containers: vec![container("c1", SERVICE, "depot-cache-local-alice-sccache")],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let node = connect(&BTreeMap::from([("n1".to_string(), address)]), "local")
        .unwrap()
        .remove("n1")
        .unwrap();
    after_task(node.as_ref(), SERVICE).await.unwrap();
    assert!(api.lock().unwrap().removed_volumes.is_empty());
}

#[tokio::test]
async fn a_service_removed_without_node_engines_still_settles() {
    use busfactory_depot::swarm::SwarmBackend;
    use busfactory_depot_core::backend::Backend;
    use docker_api::{node, service, task};

    let live = service(
        SERVICE,
        json!({"depot.managed": "true", "depot.pool": "local", "depot.attempt": "a1"}),
    );
    let mut finished = task(&live, "complete", "n1", "");
    finished["DesiredState"] = json!("shutdown");
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        services: vec![live],
        tasks: vec![finished],
        ..Api::default()
    }));
    let address = docker_api::serve(api).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    backend.remove(SERVICE).await.unwrap();
}
