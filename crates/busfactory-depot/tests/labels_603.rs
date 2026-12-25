use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, Bus};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{TicketId, PassengerRequest, PassengerState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[(&str, &[&str])]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    for (id, labels) in buses {
        backend.add_bus(id, size(4, 8));
        config.buses.insert(
            (*id).into(),
            Bus {
                labels: labels.iter().map(|l| (*l).into()).collect(),
                ..Bus::default()
            },
        );
    }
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
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64, requires: &[&str]) -> PassengerRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if !requires.is_empty() {
        wanted["requires"] = serde_json::json!(requires);
    }
    serde_json::from_value(wanted).unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, cpus, requires))
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn placed_on(&self, passenger: TicketId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", passenger, 1))
    }
}

#[tokio::test]
async fn a_passenger_that_requires_a_label_lands_on_a_bus_that_has_it() {
    let fleet = fleet(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let passenger = fleet.submit("a", 1, &["fast-disk"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    let spec = fleet.placed_on(passenger).unwrap();
    assert!(
        spec.constraints.iter().any(|c| c == "node.id==fast"),
        "{:?}",
        spec.constraints
    );
}

#[tokio::test]
async fn a_passenger_with_no_requirement_may_use_any_bus() {
    let fleet = fleet(&[("fast", &["fast-disk"])]);
    let passenger = fleet.submit("a", 1, &[]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn a_passenger_needs_every_label_it_requires() {
    let fleet = fleet(&[("one", &["gpu"]), ("both", &["gpu", "fast-disk"])]);
    let passenger = fleet.submit("a", 1, &["gpu", "fast-disk"]);
    fleet.tick().await;
    let spec = fleet.placed_on(passenger).unwrap();
    assert!(spec.constraints.iter().any(|c| c == "node.id==both"));
}

#[tokio::test]
async fn a_label_no_bus_carries_makes_the_passenger_unschedulable_with_the_reason() {
    let fleet = fleet(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let passenger = fleet.submit("a", 1, &["display"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let reason = fleet.reason(passenger);
    assert!(reason.contains("display"), "{reason}");
    assert!(fleet.placed_on(passenger).is_none());
}

#[tokio::test]
async fn a_passenger_waits_for_the_labelled_bus_instead_of_taking_a_free_one_without_it() {
    let fleet = fleet(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let first = fleet.submit("first", 4, &["fast-disk"]);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    let second = fleet.submit("second", 1, &["fast-disk"]);
    fleet.tick().await;
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.placed_on(second).is_none());
}

#[tokio::test]
async fn status_names_the_missing_label_per_bus() {
    let fleet = fleet(&[("plain", &[]), ("fast", &["fast-disk"])]);
    let first = fleet.submit("first", 4, &["fast-disk"]);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    let second = fleet.submit("second", 1, &["fast-disk"]);
    fleet.tick().await;
    let reason = fleet.reason(second);
    assert!(reason.contains("plain lacks fast-disk"), "{reason}");
    assert!(!reason.contains("fast lacks"), "{reason}");
}

#[tokio::test]
async fn the_bus_observation_carries_the_configured_labels() {
    let fleet = fleet(&[("plain", &[]), ("fast", &["fast-disk", "gpu"])]);
    let reply = fleet.coordinator.buses().await;
    let labels = |id: &str| {
        reply
            .buses
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.labels.clone())
            .unwrap()
    };
    assert!(labels("plain").is_empty());
    assert_eq!(labels("fast"), ["fast-disk", "gpu"]);
}
