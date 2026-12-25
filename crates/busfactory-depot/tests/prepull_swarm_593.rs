#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{Backend, Pull};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::json;

fn image() -> String {
    format!("registry.local/depot-rust@sha256:{}", "b".repeat(64))
}

async fn rig() -> (SwarmBackend, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    (
        SwarmBackend::new(Some(address), "local", "depot.enabled=true"),
        api,
    )
}

#[tokio::test]
async fn the_first_call_starts_a_one_shot_service_pinned_to_the_bus() {
    let (backend, api) = rig().await;
    assert_eq!(
        backend.prepull(&image(), "n1").await.unwrap(),
        Pull::Pulling
    );
    let sent = api.lock().unwrap().created.remove(0);
    assert_eq!(sent["Labels"]["depot.fleet"], "local");
    assert_eq!(sent["Labels"]["depot.prepull"], "true");
    assert!(sent["Labels"].get("depot.passenger").is_none());
    assert_eq!(
        sent["Mode"]["ReplicatedJob"],
        json!({"MaxConcurrent": 1, "TotalCompletions": 1})
    );
    assert_eq!(sent["TaskTemplate"]["ContainerSpec"]["Image"], image());
    assert_eq!(
        sent["TaskTemplate"]["Placement"]["Constraints"],
        json!(["node.id==n1"])
    );
    assert_eq!(sent["TaskTemplate"]["RestartPolicy"]["Condition"], "none");
}

#[tokio::test]
async fn a_finished_task_means_pulled_and_the_service_is_removed() {
    let (backend, api) = rig().await;
    backend.prepull(&image(), "n1").await.unwrap();
    let name = api.lock().unwrap().created[0]["Name"]
        .as_str()
        .unwrap()
        .to_string();
    let svc = service(
        &name,
        json!({"depot.managed": "true", "depot.fleet": "local", "depot.prepull": "true"}),
    );
    {
        let mut api = api.lock().unwrap();
        api.tasks = vec![task(&svc, "preparing", "n1", "")];
        api.services = vec![svc.clone()];
    }
    assert_eq!(
        backend.prepull(&image(), "n1").await.unwrap(),
        Pull::Pulling
    );
    api.lock().unwrap().tasks = vec![task(&svc, "complete", "n1", "")];
    assert_eq!(backend.prepull(&image(), "n1").await.unwrap(), Pull::Pulled);
    assert!(api.lock().unwrap().services.is_empty());
}

#[tokio::test]
async fn a_task_the_registry_refused_is_a_failed_pull_but_one_that_could_not_exec_is_not() {
    let (backend, api) = rig().await;
    backend.prepull(&image(), "n1").await.unwrap();
    let name = api.lock().unwrap().created[0]["Name"]
        .as_str()
        .unwrap()
        .to_string();
    let svc = service(
        &name,
        json!({"depot.managed": "true", "depot.fleet": "local", "depot.prepull": "true"}),
    );
    {
        let mut api = api.lock().unwrap();
        api.services = vec![svc.clone()];
        api.tasks = vec![task(
            &svc,
            "rejected",
            "n1",
            "No such image: registry.local/depot-rust",
        )];
    }
    assert!(
        matches!(backend.prepull(&image(), "n1").await.unwrap(), Pull::Failed(m) if m.contains("No such image"))
    );
    backend.prepull(&image(), "n1").await.unwrap();
    {
        let mut api = api.lock().unwrap();
        api.services = vec![svc.clone()];
        api.tasks = vec![task(
            &svc,
            "failed",
            "n1",
            "starting container failed: executable file not found",
        )];
    }
    assert_eq!(backend.prepull(&image(), "n1").await.unwrap(), Pull::Pulled);
}
