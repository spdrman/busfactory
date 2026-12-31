#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::driver::{Driver, Launch};
use busfactory_depot_core::{Platform, ResourceRequest, TicketId, TripId};
use docker_api::{bus, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

#[tokio::test]
async fn a_bind_becomes_a_bind_mount_on_the_service() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    let spec = Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["depot-runner".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB,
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
        gpus: 0,
        caches: Vec::new(),
        binds: vec![("/var/lib/depot-spool".into(), "/spool".into())],
        reserve_memory_bytes: None,
    };
    backend.launch(&spec).await.unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    assert_eq!(
        sent["TaskTemplate"]["ContainerSpec"]["Mounts"],
        json!([{"Type": "bind", "Source": "/var/lib/depot-spool", "Target": "/spool"}])
    );
}
