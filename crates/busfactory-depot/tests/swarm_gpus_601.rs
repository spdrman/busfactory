#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex, MutexGuard};

use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::driver::{Driver, Launch};
use busfactory_depot_core::{Platform, ResourceRequest, TicketId, TripId};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::{json, Value};

async fn rig() -> (SwarmDriver, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    (
        SwarmDriver::new(Some(address), "local", "depot.enabled=true"),
        api,
    )
}

fn lock(api: &Shared) -> MutexGuard<'_, Api> {
    api.lock().unwrap()
}

fn spec(gpus: u32) -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["nvidia-smi".into(), "-L".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: 1 << 30,
        },
        pids_limit: 64,
        platform: Platform::default(),
        bus: None,
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
        secrets: Vec::new(),
        gpus,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    }
}

#[tokio::test]
async fn a_gpu_passenger_reserves_the_generic_resource_and_a_cpu_passenger_does_not() {
    let (backend, api) = rig().await;
    backend.launch(&spec(2)).await.unwrap();
    backend.launch(&spec(0)).await.unwrap();
    let mut api = lock(&api);
    let with = api.created.remove(0);
    let without = api.created.remove(0);
    assert_eq!(
        with["TaskTemplate"]["Resources"]["Reservations"]["GenericResources"],
        json!([{"DiscreteResourceSpec": {"Kind": "NVIDIA-GPU", "Value": 2}}])
    );
    assert!(without["TaskTemplate"]["Resources"]["Reservations"]
        .get("GenericResources")
        .is_none());
}

#[tokio::test]
async fn a_bus_that_advertises_gpus_reports_how_many() {
    let (backend, api) = rig().await;
    {
        let mut api = lock(&api);
        let mut counted = bus("counted", 4, 8);
        counted["Description"]["Resources"]["GenericResources"] =
            json!([{"DiscreteResourceSpec": {"Kind": "NVIDIA-GPU", "Value": 2}}]);
        let mut named = bus("named", 4, 8);
        named["Description"]["Resources"]["GenericResources"] = json!([
            {"NamedResourceSpec": {"Kind": "NVIDIA-GPU", "Value": "GPU-a"}},
            {"NamedResourceSpec": {"Kind": "NVIDIA-GPU", "Value": "GPU-b"}},
            {"NamedResourceSpec": {"Kind": "SSD", "Value": "nvme0"}}
        ]);
        api.buses = vec![bus("none", 4, 8), counted, named];
    }
    let buses = backend.buses().await.unwrap();
    let total = |id: &str| buses.iter().find(|w| w.id == id).unwrap().gpus.total;
    assert_eq!(total("none"), 0);
    assert_eq!(total("counted"), 2);
    assert_eq!(total("named"), 2);
}

#[tokio::test]
async fn the_cards_a_task_was_given_show_in_what_is_observed() {
    let (backend, api) = rig().await;
    {
        let mut api = lock(&api);
        let mut s = service(
            "depot-local-x-a1",
            json!({"depot.managed": "true", "depot.fleet": "local"}),
        );
        s["ID"] = json!("id-depot-local-x-a1");
        let mut t: Value = task(&s, "running", "n1", "");
        t["Spec"]["Resources"]["Reservations"]["GenericResources"] =
            json!([{"DiscreteResourceSpec": {"Kind": "NVIDIA-GPU", "Value": 1}}]);
        t["GenericResources"] =
            json!([{"NamedResourceSpec": {"Kind": "NVIDIA-GPU", "Value": "GPU-4f2a"}}]);
        api.services = vec![s];
        api.tasks = vec![t];
    }
    let seen = backend.list_owned().await.unwrap();
    assert_eq!(seen[0].gpus, ["GPU-4f2a"]);
}

fn seeded(gpu: bool) -> (Vec<Value>, Vec<Value>) {
    let mut s = service(
        "depot-local-x-a1",
        json!({"depot.managed": "true", "depot.fleet": "local"}),
    );
    s["ID"] = json!("id-depot-local-x-a1");
    let mut t: Value = task(&s, "running", "n1", "");
    if gpu {
        t["Spec"]["Resources"]["Reservations"]["GenericResources"] =
            json!([{"DiscreteResourceSpec": {"Kind": "NVIDIA-GPU", "Value": 1}}]);
    }
    (vec![s], vec![t])
}

#[tokio::test]
async fn reading_the_assigned_card_costs_one_counted_call_and_only_for_a_gpu_task() {
    let mut deltas = Vec::new();
    for gpu in [false, true] {
        let (backend, api) = rig().await;
        {
            let mut api = lock(&api);
            (api.services, api.tasks) = seeded(gpu);
        }
        backend.list_owned().await.unwrap();
        let before = backend.readings().calls;
        backend.list_owned().await.unwrap();
        deltas.push(backend.readings().calls - before);
    }
    assert_eq!(deltas[1], deltas[0] + 1, "{deltas:?}");
}

#[tokio::test]
async fn an_engine_that_names_the_field_assigned_generic_resources_works_too() {
    let (backend, api) = rig().await;
    {
        let mut api = lock(&api);
        let mut s = service(
            "depot-local-x-a1",
            json!({"depot.managed": "true", "depot.fleet": "local"}),
        );
        s["ID"] = json!("id-depot-local-x-a1");
        let mut t: Value = task(&s, "running", "n1", "");
        t["AssignedGenericResources"] =
            json!([{"NamedResourceSpec": {"Kind": "NVIDIA-GPU", "Value": "GPU-9c1d"}}]);
        api.services = vec![s];
        api.tasks = vec![t];
    }
    let seen = backend.list_owned().await.unwrap();
    assert_eq!(seen[0].gpus, ["GPU-9c1d"]);
}
