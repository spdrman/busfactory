#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::{ErrorCode, Platform};
use docker_api::{bus, Api, Shared};
use serde_json::json;

async fn rig(limit_ms: u64) -> (tempfile::TempDir, Arc<Coordinator>, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().to_path_buf();
    config.limits.prepull_images = false;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_call_timeout(Duration::from_millis(limit_ms));
    let c = Coordinator::open(
        config,
        None,
        Arc::new(backend),
        Arc::new(busfactory_depot_core::clock::SystemClock),
    )
    .unwrap();
    (dir, c, api)
}

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn maintain() -> BusChange {
    BusChange {
        standing: Standing::Maintenance,
        why: "swap".into(),
        now: false,
    }
}

fn label_updates(api: &Shared) -> usize {
    api.lock()
        .unwrap()
        .calls
        .iter()
        .filter(|call| call.contains("/nodes/n1/update"))
        .count()
}

#[tokio::test]
async fn maintain_takes_the_name_the_buses_table_shows_768() {
    for declared in [false, true] {
        let (dir, c, api) = rig(5_000).await;
        api.lock().unwrap().buses[0]["Spec"]["Labels"]["depot.host"] = json!("venus");
        if declared {
            let path = dir.path().join("c.toml");
            std::fs::write(
                &path,
                format!(
                    "[server]\nstate_dir = {:?}\n[buses.venus]\ndisk = \"4GiB\"\n",
                    dir.path()
                ),
            )
            .unwrap();
            c.set_config_path(Some(path));
            c.reload("op").unwrap();
        }
        c.reconcile().await.unwrap();
        assert_eq!(c.buses().await.buses[0].display_name(), "venus");
        api.lock().unwrap().calls.clear();
        let answer = c.set_bus(&operator(), "venus", &maintain()).await;
        assert!(
            !matches!(&answer, Err(e) if e.code == ErrorCode::NotFound),
            "declared {declared}: {answer:?}"
        );
        let rows: Vec<String> = c
            .roster()
            .unwrap()
            .into_iter()
            .map(|m| m.hostname)
            .collect();
        assert_eq!(rows, ["n1"], "declared {declared}");
        assert_eq!(label_updates(&api), 1, "declared {declared}");
    }
}
