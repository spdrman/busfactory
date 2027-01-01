use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, ResourceRequest};

const GIB: u64 = 1 << 30;

const WITH_E2E: &str = "[buses.a]\n[buses.b]\n[queues.e2e]\nbuses = [\"b\"]\n";
const WITHOUT_E2E: &str = "[buses.a]\n[buses.b]\n";

fn rig() -> (tempfile::TempDir, std::path::PathBuf, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let state = dir.path().join("state");
    let text = format!("[server]\nstate_dir = {state:?}\n{WITH_E2E}");
    std::fs::write(&path, &text).unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "b",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::parse(&text).unwrap();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    coordinator.set_config_path(Some(path.clone()));
    (dir, path, coordinator)
}

fn rewrite(dir: &tempfile::TempDir, path: &std::path::Path, queues: &str) {
    let state = dir.path().join("state");
    std::fs::write(path, format!("[server]\nstate_dir = {state:?}\n{queues}")).unwrap();
}

fn submit(coordinator: &Coordinator, key: &str) -> busfactory_depot_core::TicketId {
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "queue": "e2e",
    }))
    .unwrap();
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    coordinator.submit(&who, &request).unwrap().ticket_id
}

#[test]
fn a_reload_that_removes_a_queue_with_unfinished_passengers_is_refused_969() {
    let (dir, path, coordinator) = rig();
    submit(&coordinator, "one");
    submit(&coordinator, "two");
    rewrite(&dir, &path, WITHOUT_E2E);
    let refused = coordinator.reload("coordinator").unwrap_err();
    assert!(
        refused
            .message
            .contains("queues.e2e cannot be removed while 2 passengers in it are unfinished"),
        "{}",
        refused.message
    );
    assert!(coordinator.config().queues().contains_key("e2e"));
}

#[test]
fn a_reload_that_removes_an_empty_queue_goes_through_969() {
    let (dir, path, coordinator) = rig();
    rewrite(&dir, &path, WITHOUT_E2E);
    coordinator.reload("coordinator").unwrap();
    assert!(!coordinator.config().queues().contains_key("e2e"));
}

#[test]
fn a_reload_that_removes_a_queue_whose_passengers_are_cancelled_goes_through_969() {
    let (dir, path, coordinator) = rig();
    let passenger = submit(&coordinator, "one");
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    coordinator.cancel(&who, passenger).unwrap();
    rewrite(&dir, &path, WITHOUT_E2E);
    coordinator.reload("coordinator").unwrap();
    assert!(!coordinator.config().queues().contains_key("e2e"));
}
