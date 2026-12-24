#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::Backend;
use serde_json::json;

#[tokio::test]
async fn a_replaced_node_gets_the_label_and_not_the_dead_one_with_its_hostname_743() {
    let node = |id: &str, state: &str, created: &str| {
        let mut node = docker_api::node(id, 4, 8);
        node["Description"]["Hostname"] = json!("MARS");
        node["Status"]["State"] = json!(state);
        node["CreatedAt"] = json!(created);
        node["Version"] = json!({"Index": 7});
        node
    };
    let api: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api {
        swarm_active: true,
        nodes: vec![
            node("dead", "down", "2026-12-20T10:00:00Z"),
            node("older", "ready", "2026-12-21T10:00:00Z"),
            node("newest", "ready", "2026-12-23T10:00:00Z"),
            node("gone", "down", "2026-12-24T10:00:00Z"),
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
        .filter(|call| call.starts_with("POST /nodes/"))
        .cloned()
        .collect();
    assert_eq!(updates, ["POST /nodes/newest/update"]);
}
