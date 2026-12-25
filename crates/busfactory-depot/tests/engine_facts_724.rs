#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::Backend;
use docker_api::{node, Api, Shared};
use serde_json::json;

#[tokio::test]
async fn issue_724_workers_carry_what_the_engine_says_about_the_node() {
    let mut manager = node("m1", 4, 8);
    manager["Spec"]["Role"] = json!("manager");
    manager["ManagerStatus"] =
        json!({"Leader": true, "Reachability": "reachable", "Addr": "10.0.0.1:2377"});
    manager["Description"]["Platform"]["Architecture"] = json!("aarch64");
    let mut drained = node("n2", 4, 8);
    drained["Spec"]["Availability"] = json!("drain");
    drained["Status"]["State"] = json!("down");
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8), manager, drained],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    let workers = backend.workers().await.unwrap();
    let engine = |id: &str| {
        let w = workers.iter().find(|w| w.id == id).unwrap();
        serde_json::to_value(&w.engine).unwrap()
    };
    assert_eq!(
        engine("n1"),
        json!({"version": "29.10.1", "os": "linux", "arch": "x86_64", "role": "worker",
               "state": "ready", "availability": "active", "addr": "10.0.0.2"})
    );
    assert_eq!(engine("m1")["role"], "manager");
    assert_eq!(engine("m1")["manager"], "leader");
    assert_eq!(engine("m1")["arch"], "aarch64");
    assert_eq!(engine("n2")["availability"], "drain");
    assert_eq!(engine("n2")["state"], "down");
}
