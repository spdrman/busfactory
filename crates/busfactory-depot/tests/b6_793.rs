#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::{PassengerRequest, Platform};
use docker_api::{bus, task, Api, Shared};
use serde_json::json;

fn submit(c: &Coordinator, key: &str) {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"], "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600, "idempotency_key": key,
    }))
    .unwrap();
    c.submit(
        &Principal {
            name: "alice".into(),
            operator: false,
        },
        &request,
    )
    .unwrap();
}

async fn seven_second_gets(bus_url: bool) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 8, 256)],
        ..Default::default()
    }));
    api.lock().unwrap().late = vec![("GET /", Duration::from_secs(7))];
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap().keep();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.clone();
    config.limits.prepull_images = false;
    if bus_url {
        config.server.bus_url = Some("https://coordinator.local:8787".into());
    }
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let swarm = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    let c = Coordinator::open(config, None, Arc::new(swarm), Arc::new(SystemClock)).unwrap();
    for n in 0..60 {
        submit(&c, &format!("k{n}"));
    }
    let born: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let sim = {
        let (api, born) = (api.clone(), born.clone());
        tokio::spawn(async move {
            loop {
                {
                    let mut api = api.lock().unwrap();
                    let tasks: Vec<_> = api
                        .services
                        .iter()
                        .map(|s| {
                            let name = s["Spec"]["Name"].as_str().unwrap().to_string();
                            let at = *born
                                .lock()
                                .unwrap()
                                .entry(name.clone())
                                .or_insert_with(Instant::now);
                            let mut t = task(
                                s,
                                if at.elapsed() > Duration::from_secs(20) {
                                    "complete"
                                } else {
                                    "running"
                                },
                                "n1",
                                "",
                            );
                            t["ID"] = json!(format!("task-{name}"));
                            t
                        })
                        .collect();
                    api.tasks = tasks;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    let running = c.clone();
    let handle = tokio::spawn(async move { running.run().await });
    tokio::time::sleep(Duration::from_secs(360)).await;
    handle.abort();
    sim.abort();
    let db = rusqlite::Connection::open(dir.join("journal.sqlite")).unwrap();
    let succeeded: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM events WHERE state = 'succeeded'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let started = born.lock().unwrap().len();
    println!(
        "B6 every GET 7 s, bus url {bus_url}: {started} started, {succeeded} succeeded in 6 min"
    );
    assert!(started >= 6, "only {started} started");
    assert!(bus_url || succeeded >= 3, "only {succeeded} succeeded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs for six minutes in real time"]
async fn every_get_at_seven_seconds_with_a_bus_url_still_starts_passengers_793() {
    seven_second_gets(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs for six minutes in real time"]
async fn every_get_at_seven_seconds_still_starts_and_finishes_passengers_793() {
    seven_second_gets(false).await;
}
