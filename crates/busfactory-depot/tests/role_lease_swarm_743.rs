#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::Backend;
use serde_json::json;

#[tokio::test]
async fn a_replaced_bus_gets_the_label_and_not_the_dead_one_with_its_hostname_743() {
    let bus = |id: &str, state: &str, created: &str| {
        let mut bus = docker_api::bus(id, 4, 8);
        bus["Description"]["Hostname"] = json!("MARS");
        bus["Status"]["State"] = json!(state);
        bus["CreatedAt"] = json!(created);
        bus["Version"] = json!({"Index": 7});
        bus
    };
    let api: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api {
        swarm_active: true,
        buses: vec![
            bus("dead", "down", "2026-12-20T10:00:00Z"),
            bus("older", "ready", "2026-12-21T10:00:00Z"),
            bus("newest", "ready", "2026-12-23T10:00:00Z"),
            bus("gone", "down", "2026-12-24T10:00:00Z"),
        ],
        ..docker_api::Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    let _ = backend.restore_node_label("mars").await;
    let updates: Vec<String> = api
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|call| call.starts_with("POST /buses/"))
        .cloned()
        .collect();
    assert_eq!(updates, ["POST /buses/newest/update"]);
}
