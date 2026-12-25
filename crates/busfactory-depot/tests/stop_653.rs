#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{Backend, BackendErrorKind};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::{json, Value};

const SERVICE: &str = "depot-local-passenger-a1";
const CONTAINER: &str = "cafe01";

fn labels() -> Value {
    json!({"depot.managed": "true", "depot.fleet": "local"})
}

fn running_task() -> Value {
    let mut t = task(&service(SERVICE, labels()), "running", "n1", "");
    t["Status"]["ContainerStatus"]["ContainerID"] = json!(CONTAINER);
    t
}

fn container(running: bool) -> Value {
    json!({
        "Id": CONTAINER,
        "State": {"Running": running, "Status": if running { "running" } else { "exited" }},
        "Config": {"Labels": labels()},
    })
}

async fn rig(engine_known: bool, containers: Vec<Value>) -> (SwarmBackend, Shared, Shared) {
    let manager: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        services: vec![service(SERVICE, labels())],
        tasks: vec![running_task()],
        ..Api::default()
    }));
    let engine: Shared = Arc::new(Mutex::new(Api {
        containers,
        ..Api::default()
    }));
    let manager_at = docker_api::serve(manager.clone()).await;
    let engine_at = docker_api::serve(engine.clone()).await;
    let mut backend = SwarmBackend::new(Some(manager_at), "local", "depot.enabled=true");
    if engine_known {
        backend = backend.with_bus_engines([("n1".to_string(), engine_at)]);
    }
    (backend, manager, engine)
}

#[tokio::test]
async fn a_stop_is_not_confirmed_while_the_container_still_runs_on_its_bus() {
    let (backend, manager, _engine) = rig(true, vec![container(true)]).await;
    let refused = backend.remove(SERVICE).await.unwrap_err();
    assert_eq!(refused.kind, BackendErrorKind::Ambiguous, "{refused}");
    assert!(manager.lock().unwrap().services.is_empty());
    assert!(manager.lock().unwrap().tasks.is_empty());
}

#[tokio::test]
async fn the_stop_stays_unconfirmed_on_every_retry_until_the_container_has_exited() {
    let (backend, _manager, engine) = rig(true, vec![container(true)]).await;
    backend.remove(SERVICE).await.unwrap_err();
    backend.remove(SERVICE).await.unwrap_err();
    engine.lock().unwrap().containers = vec![container(false)];
    backend.remove(SERVICE).await.unwrap();
}

#[tokio::test]
async fn a_container_that_is_already_gone_confirms_the_stop() {
    let (backend, _manager, _engine) = rig(true, Vec::new()).await;
    backend.remove(SERVICE).await.unwrap();
}

#[tokio::test]
async fn an_exited_container_confirms_the_stop_at_once() {
    let (backend, _manager, _engine) = rig(true, vec![container(false)]).await;
    backend.remove(SERVICE).await.unwrap();
}

#[tokio::test]
async fn a_task_that_already_finished_needs_no_look_at_the_engine() {
    let (backend, manager, _engine) = rig(false, Vec::new()).await;
    manager.lock().unwrap().tasks[0]["Status"]["State"] = json!("complete");
    backend.remove(SERVICE).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_bus_without_an_engine_address_says_so_and_holds_for_a_grace_before_the_stop_counts() {
    let (backend, _manager, _engine) = rig(false, Vec::new()).await;
    let held = backend.remove(SERVICE).await.unwrap_err();
    assert_eq!(held.kind, BackendErrorKind::Ambiguous, "{held}");
    assert!(
        held.message.contains("stop not confirmed on the bus"),
        "{held}"
    );
    tokio::time::advance(Duration::from_secs(60)).await;
    backend.remove(SERVICE).await.unwrap_err();
    tokio::time::advance(Duration::from_secs(70)).await;
    backend.remove(SERVICE).await.unwrap();
}
