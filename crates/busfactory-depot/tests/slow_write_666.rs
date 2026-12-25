use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, ResourceRequest};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn request(key: &str) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handlers_answer_while_a_write_is_stuck_on_the_disk_666() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    let state = dir.path().join("state");
    let mut config = DepotConfig::default();
    config.server.state_dir = state.clone();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let passenger = coordinator
        .submit(&alice(), &request("first"))
        .unwrap()
        .ticket_id;
    coordinator.reconcile().await.unwrap();

    let other = rusqlite::Connection::open(state.join("journal.sqlite")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let stuck = {
        let coordinator = coordinator.clone();
        tokio::task::spawn_blocking(move || coordinator.cancel(&alice(), passenger))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;

    let handlers = {
        let coordinator = coordinator.clone();
        tokio::spawn(async move {
            let status = coordinator.status(&alice(), passenger).is_ok();
            let listed = coordinator.list(&alice(), &ListQuery::default()).is_ok();
            let queue = coordinator.queue().await.is_ok();
            let buses = !coordinator.buses().await.buses.is_empty();
            let waited = coordinator
                .wait_change(&alice(), passenger, 0)
                .await
                .is_ok();
            (status, listed, queue, buses, waited)
        })
    };
    let answers = tokio::time::timeout(Duration::from_secs(2), handlers).await;
    other.execute_batch("ROLLBACK").unwrap();

    assert_eq!(
        answers.ok().map(Result::unwrap),
        Some((true, true, true, true, true)),
        "a handler waited for the stuck write"
    );
    stuck.await.unwrap().unwrap();
}
