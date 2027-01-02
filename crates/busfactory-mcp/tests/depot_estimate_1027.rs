mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::estimates::Estimate;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_mcp::{Depot, Server};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn call(server: &Server, name: &str, args: Value) -> Value {
    let reply = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(server.call_async(None, None, name, args.as_object().cloned(), Instant::now()))
        .unwrap();
    assert_ne!(reply.is_error, Some(true), "{name}: {reply:?}");
    reply.structured_content.expect("structured content")
}

#[test]
fn depot_status_carries_the_estimate_of_a_finished_passenger_1027() {
    let mut caps = common::caps();
    caps.allow("depot-control").unwrap();
    let (server, home) = common::server(caps, Redactor::new());
    let project = home.path().join("proj").canonicalize().unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let server = server.with_depot(Depot {
        client: fleet.clone(),
        config: DepotConfig::default(),
        stage: Box::new(move |_root| {
            let fleet = staging.clone();
            Box::pin(async move {
                fleet
                    .stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    let made = call(
        &server,
        "depot_submit",
        json!({"workspace": ".", "argv": ["cargo", "test"], "profile": "unit-test", "image": "rust", "idempotency_key": "e1"}),
    );
    let passenger = made["ticket_id"].as_str().unwrap().parse().unwrap();
    fleet
        .set_estimate(
            passenger,
            Estimate {
                asked_memory_bytes: 10 * GIB,
                asked_cpu_millicores: 4000,
                peak_anon_bytes: Some(2 * GIB),
                peak_memory_bytes: Some(9 * GIB),
                used_cpu_millicores: Some(900),
                suggested_memory_bytes: Some(3 * GIB),
                samples: 10,
                over_asked: true,
            },
        )
        .unwrap();
    let status = call(
        &server,
        "depot_status",
        json!({"ticket_id": made["ticket_id"]}),
    );
    assert_eq!(status["estimate"]["suggested_memory_bytes"], 3 * GIB);
    assert_eq!(status["estimate"]["over_asked"], true);
}
