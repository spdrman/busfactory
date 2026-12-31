#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::cache::CacheMount;
use busfactory_depot_core::driver::{Driver, DriverErrorKind, Launch, SecretMount};
use busfactory_depot_core::{Platform, ResourceRequest, TicketId, TripId};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::json;

const FLEET: &str = "local";

async fn rig() -> (SwarmDriver, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    (
        SwarmDriver::new(Some(address), FLEET, "depot.enabled=true"),
        api,
    )
}

fn launch() -> Launch {
    Launch {
        fleet: FLEET.into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["true".into()],
        env: Default::default(),
        resources: ResourceRequest::parse("1", "1GiB").unwrap(),
        pids_limit: 64,
        platform: Platform::default(),
        bus: Some("n1".into()),
        manifest: None,
        blobs: None,
        deadline_ms: None,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
    }
}

#[tokio::test]
async fn output_resumes_after_a_sequence_that_lies_past_the_byte_cap_920() {
    let (swarm, api) = rig().await;
    let name = "depot-local-x-a1";
    let live = service(name, json!({"depot.managed": "true", "depot.fleet": FLEET}));
    {
        let mut api = api.lock().unwrap();
        api.tasks = vec![task(&live, "running", "n1", "")];
        api.services = vec![live];
        api.logs = (0..2_000).map(|i| (1, format!("line-{i}\n"))).collect();
    }
    let mut after = 0;
    let mut seqs = Vec::new();
    for _ in 0..2_000 {
        let page = swarm.output(name, after, 256).await.unwrap();
        assert!(
            !page.chunks.is_empty() || !page.truncated,
            "a cut page with no chunk stalls the resume after {after}"
        );
        for chunk in page.chunks {
            assert_eq!(chunk.seq, after + 1);
            after = chunk.seq;
            seqs.push(chunk.seq);
        }
        if !page.truncated {
            break;
        }
    }
    assert_eq!(seqs.len(), 2_000, "{} of 2000 lines came back", seqs.len());
}

#[tokio::test]
async fn a_driver_that_declares_fewer_capabilities_refuses_what_it_cannot_do_920() {
    let (swarm, api) = rig().await;
    let whole = swarm.capabilities();
    let swarm = swarm.with_capabilities(busfactory_depot_core::driver::Capabilities {
        gpus: false,
        volumes: false,
        secret_files: false,
        own_queue: false,
        ..whole
    });
    let mut needs_gpus = launch();
    needs_gpus.gpus = 1;
    let mut needs_volumes = launch();
    needs_volumes.caches.push(CacheMount {
        volume: "cache".into(),
        target: "/cache".into(),
        options: None,
    });
    let mut needs_secrets = launch();
    needs_secrets.secrets.push(SecretMount {
        secret: "token".into(),
        target: "/run/secrets/token".into(),
        data: Some("value".into()),
    });
    let mut needs_a_queue = launch();
    needs_a_queue.bus = None;
    let mut needs_sidecars = launch();
    needs_sidecars.sidecars = true;
    let mut needs_a_nested_engine = launch();
    needs_a_nested_engine.nested_engine = true;
    let mut needs_a_quiet_host = launch();
    needs_a_quiet_host.quiet_host = true;
    for (what, wanted) in [
        ("sidecars", needs_sidecars),
        ("a nested engine", needs_a_nested_engine),
        ("a quiet host", needs_a_quiet_host),
        ("gpus", needs_gpus),
        ("volumes", needs_volumes),
        ("secret files", needs_secrets),
        ("a queue of its own", needs_a_queue),
    ] {
        let answer = swarm.launch(&wanted).await;
        assert!(
            matches!(&answer, Err(e) if e.kind == DriverErrorKind::Rejected),
            "a launch that needs {what} answered {answer:?}"
        );
    }
    let calls = api.lock().unwrap().calls.clone();
    assert!(
        !calls.iter().any(
            |c| c.starts_with("POST /services/create") || c.starts_with("POST /secrets/create")
        ),
        "a refused launch left something behind: {calls:?}"
    );
}
