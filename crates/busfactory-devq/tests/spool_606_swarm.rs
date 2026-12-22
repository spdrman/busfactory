#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_devq::swarm::SwarmBackend;
use busfactory_devq_core::backend::{Backend, ServiceSpec};
use busfactory_devq_core::{AttemptId, JobId, Platform, ResourceRequest};
use docker_api::{node, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

#[tokio::test]
async fn a_bind_becomes_a_bind_mount_on_the_service() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "devq.enabled=true");
    let spec = ServiceSpec {
        pool: "local".into(),
        job_id: JobId::new(),
        attempt_id: AttemptId::new(),
        attempt_number: 1,
        image: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
        command: vec!["devq-runner".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB,
        },
        pids_limit: 64,
        platform: Platform::default(),
        constraints: Vec::new(),
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: vec![("/var/lib/devq-spool".into(), "/spool".into())],
        reserve_memory_bytes: None,
    };
    backend.create(&spec).await.unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    assert_eq!(
        sent["TaskTemplate"]["ContainerSpec"]["Mounts"],
        json!([{"Type": "bind", "Source": "/var/lib/devq-spool", "Target": "/spool"}])
    );
}
