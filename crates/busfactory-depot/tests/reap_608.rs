#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver, DriverErrorKind, Leftover, TaskState};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};
use docker_api::{bus, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

fn leftover(bus: &str, container: &str) -> Leftover {
    Leftover {
        service: String::new(),
        bus: bus.into(),
        container: container.into(),
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
    _dir: tempfile::TempDir,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        backend,
        coordinator,
        _dir: dir,
    }
}

impl Fleet {
    async fn running_passenger_with_a_stuck_stop(&self) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let passenger = self
            .coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id;
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
        self.backend
            .stick_removal(&service_name("local", passenger, 1));
        self.backend.set_task(
            &service_name("local", passenger, 1),
            TaskState::Running,
            None,
        );
        passenger
    }
}

#[tokio::test]
async fn a_forced_cancel_has_the_leftover_container_removed_on_its_bus() {
    let fleet = fleet();
    let passenger = fleet.running_passenger_with_a_stuck_stop().await;
    fleet
        .backend
        .set_leftover(&service_name("local", passenger, 1), "w1", "c0ffee");
    fleet
        .backend
        .set_leftover("depot-local-someone-else-a1", "w1", "other");
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), passenger)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::OutcomeUnknown);
    assert_eq!(
        fleet.backend.containers_removed(),
        [("w1".to_string(), "c0ffee".to_string())]
    );
}

#[tokio::test]
async fn a_bus_that_refuses_does_not_stop_the_forced_cancel_from_settling() {
    let fleet = fleet();
    let passenger = fleet.running_passenger_with_a_stuck_stop().await;
    fleet
        .backend
        .set_leftover(&service_name("local", passenger, 1), "w1", "c0ffee");
    fleet.backend.refuse_container_removal();
    let reply = fleet
        .coordinator
        .cancel_force(&alice(), passenger)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::OutcomeUnknown);
    assert!(fleet.backend.containers_removed().is_empty());
}

fn engine(containers: Vec<serde_json::Value>) -> Api {
    Api {
        containers,
        ..Api::default()
    }
}

fn container(id: &str, fleet: &str) -> serde_json::Value {
    json!({"Id": id, "Config": {"Labels": {"depot.managed": "true", "depot.fleet": fleet}}})
}

async fn rig(containers: Vec<serde_json::Value>) -> (SwarmDriver, Shared) {
    let manager: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let bus_engine: Shared = Arc::new(Mutex::new(engine(containers)));
    let manager_at = docker_api::serve(manager).await;
    let engine_at = docker_api::serve(bus_engine.clone()).await;
    let backend = SwarmDriver::new(Some(manager_at), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_at)]);
    (backend, bus_engine)
}

#[tokio::test]
async fn a_container_of_this_fleet_is_removed_through_its_buses_engine_with_force() {
    let (backend, engine) = rig(vec![container("abc", "local")]).await;
    backend.reap(&leftover("n1", "abc")).await.unwrap();
    let removed = engine.lock().unwrap().removed_containers.clone();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(
        removed[0].starts_with("abc?") && removed[0].contains("force=true"),
        "{removed:?}"
    );
}

#[tokio::test]
async fn a_container_that_is_not_this_fleets_is_left_alone() {
    let (backend, engine) = rig(vec![container("foreign", "somebody-else")]).await;
    let refused = backend.reap(&leftover("n1", "foreign")).await.unwrap_err();
    assert_eq!(refused.kind, DriverErrorKind::NotOwned, "{refused}");
    assert!(engine.lock().unwrap().removed_containers.is_empty());
}

#[tokio::test]
async fn a_bus_without_an_engine_address_is_refused() {
    let (backend, engine) = rig(vec![container("abc", "local")]).await;
    let refused = backend.reap(&leftover("n2", "abc")).await.unwrap_err();
    assert_eq!(refused.kind, DriverErrorKind::Rejected, "{refused}");
    assert!(engine.lock().unwrap().removed_containers.is_empty());
}
