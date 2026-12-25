#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::Backend;
use docker_api::{bus, service, task, Api, Shared};
use serde_json::json;

async fn rig() -> (SwarmBackend, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8), bus("n2", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    (
        SwarmBackend::new(Some(address), "local", "depot.enabled=true"),
        api,
    )
}

fn with_container(mut task: serde_json::Value, id: &str) -> serde_json::Value {
    task["Status"]["ContainerStatus"]["ContainerID"] = json!(id);
    task
}

#[tokio::test]
async fn a_running_container_of_a_removed_service_is_a_leftover_with_its_bus_and_id() {
    let (backend, api) = rig().await;
    let gone = service(
        "depot-local-gone-a1",
        json!({"depot.managed": "true", "depot.fleet": "local"}),
    );
    lock_tasks(
        &api,
        vec![with_container(task(&gone, "running", "n2", ""), "c0ffee")],
        vec![],
    );
    let left = backend.leftovers().await.unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].service, "depot-local-gone-a1");
    assert_eq!(left[0].bus, "n2");
    assert_eq!(left[0].container, "c0ffee");
}

#[tokio::test]
async fn containers_that_are_not_a_problem_are_not_leftovers() {
    let (backend, api) = rig().await;
    let mine = json!({"depot.managed": "true", "depot.fleet": "local"});
    let other = json!({"depot.managed": "true", "depot.fleet": "somebody-else"});
    let live = service("depot-local-live-a1", mine.clone());
    let done = service("depot-local-done-a1", mine.clone());
    let foreign = service("depot-other-x-a1", other);
    let tasks = vec![
        with_container(task(&live, "running", "n1", ""), "live1"),
        with_container(task(&done, "complete", "n1", ""), "done1"),
        with_container(task(&foreign, "running", "n1", ""), "foreign1"),
    ];
    lock_tasks(&api, tasks, vec![live]);
    assert!(backend.leftovers().await.unwrap().is_empty());
}

fn lock_tasks(api: &Shared, tasks: Vec<serde_json::Value>, services: Vec<serde_json::Value>) {
    let mut api = api.lock().unwrap();
    api.tasks = tasks;
    api.services = services;
}
