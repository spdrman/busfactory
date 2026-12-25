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
use busfactory_depot_core::{PassengerRequest, PassengerState, Platform, TicketId};
use docker_api::{bus, task, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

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
        .with_call_timeout(Duration::from_millis(limit_ms))
        .with_stale_limit(Duration::from_millis(limit_ms * 2));
    let c = Coordinator::open(
        config,
        None,
        Arc::new(backend),
        Arc::new(busfactory_depot_core::clock::SystemClock),
    )
    .unwrap();
    (dir, c, api)
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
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

fn submit(c: &Coordinator) -> TicketId {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    c.submit(&alice(), &request).unwrap().ticket_id
}

fn label_updates(api: &Shared) -> usize {
    api.lock()
        .unwrap()
        .calls
        .iter()
        .filter(|call| call.contains("/nodes/n1/update"))
        .count()
}

async fn riding() -> (tempfile::TempDir, Arc<Coordinator>, Shared, TicketId) {
    let (dir, c, api) = rig(150).await;
    let passenger = submit(&c);
    c.reconcile().await.unwrap();
    let made = api.lock().unwrap().services[0].clone();
    api.lock().unwrap().tasks = vec![task(&made, "running", "n1", "")];
    c.reconcile().await.unwrap();
    c.reconcile().await.unwrap();
    assert_eq!(
        c.status(&alice(), passenger).unwrap().state,
        PassengerState::Running
    );
    (dir, c, api, passenger)
}

#[tokio::test]
async fn maintain_keeps_the_label_when_the_manager_cannot_say_who_rides_765() {
    let (_dir, c, api, passenger) = riding().await;
    api.lock().unwrap().delays = vec![("GET /services", Duration::from_secs(3))];
    api.lock().unwrap().calls.clear();
    let answer = c.set_bus(&operator(), "n1", &maintain()).await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(label_updates(&api), 0);
    assert_eq!(
        c.status(&alice(), passenger).unwrap().state,
        PassengerState::Running
    );
}

#[tokio::test]
async fn an_idle_bus_keeps_its_label_while_the_manager_cannot_be_asked_765() {
    let (_dir, c, api) = rig(150).await;
    c.reconcile().await.unwrap();
    api.lock().unwrap().delays = vec![("GET /services", Duration::from_secs(3))];
    api.lock().unwrap().calls.clear();
    let answer = c.set_bus(&operator(), "n1", &maintain()).await;
    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(label_updates(&api), 0);
    let held = c.roster().unwrap();
    assert_eq!(held[0].standing, Standing::Maintenance);
}

#[tokio::test]
async fn a_bus_held_after_a_failed_count_loses_its_label_once_a_pass_counts_nobody_765() {
    let (_dir, c, api) = rig(150).await;
    c.reconcile().await.unwrap();
    api.lock().unwrap().delays = vec![("GET /services", Duration::from_secs(3))];
    c.set_bus(&operator(), "n1", &maintain()).await.unwrap_err();
    api.lock().unwrap().delays.clear();
    tokio::time::sleep(Duration::from_millis(50)).await;
    c.reconcile().await.unwrap();
    c.reconcile().await.unwrap();
    assert!(label_updates(&api) >= 1);
}

#[tokio::test]
async fn maintain_waits_for_a_pass_that_is_placing_and_then_counts_its_passenger_765() {
    let (_dir, c, api) = rig(5_000).await;
    c.reconcile().await.unwrap();
    let passenger = submit(&c);
    api.lock().unwrap().delays = vec![("POST /services/create", Duration::from_millis(800))];
    api.lock().unwrap().calls.clear();
    let pass = tokio::spawn({
        let c = c.clone();
        async move { c.reconcile().await }
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    let change = tokio::spawn({
        let c = c.clone();
        async move { c.set_bus(&operator(), "n1", &maintain()).await }
    });
    pass.await.unwrap().unwrap();
    assert!(!change.is_finished());
    let riding = change.await.unwrap().unwrap();
    assert_ne!(
        c.status(&alice(), passenger).unwrap().state,
        PassengerState::Queued
    );
    assert_eq!(riding, 1);
    assert_eq!(label_updates(&api), 0);
}
