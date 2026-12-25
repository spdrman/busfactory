use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::backend::Backend;
use busfactory_depot_core::bus::BusInfo;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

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

fn fleet(buses: &[(&str, ResourceRequest)], expected: &[&str]) -> Fleet {
    fleet_with(buses, expected, 32)
}

fn fleet_with(buses: &[(&str, ResourceRequest)], expected: &[&str], ceiling: u32) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, total) in buses {
        backend.add_bus(id, *total);
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.max_outstanding_services = ceiling;
    config.fleet.expected_buses = expected.iter().map(|n| n.to_string()).collect();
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

fn request(key: &str, cpus: u64) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, cpus: u64) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, cpus))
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

    fn placed_on(&self, passenger: TicketId) -> Option<String> {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .bus_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn set_eligible(&self, id: &str, eligible: bool, why: &str) {
        let mut bus: BusInfo = self
            .backend
            .buses()
            .await
            .unwrap()
            .into_iter()
            .find(|w| w.id == id)
            .unwrap();
        self.backend.remove_bus(id);
        bus.eligible = eligible;
        bus.ineligible_reasons = if eligible {
            Vec::new()
        } else {
            vec![why.to_string()]
        };
        self.backend.add_bus_info(bus);
    }

    async fn take_out(&self, id: &str, why: &str) {
        self.set_eligible(id, false, why).await;
    }
}

fn operator() -> Principal {
    Principal {
        name: "root".into(),
        operator: true,
    }
}

impl Fleet {
    async fn put_in_maintenance(&self, id: &str) {
        self.take_out(id, "no bus label depot.enabled=true").await;
        let change = BusChange {
            standing: Standing::Maintenance,
            why: "disk swap".into(),
            now: true,
        };
        self.coordinator
            .set_bus(&operator(), id, &change)
            .await
            .unwrap();
    }

    async fn check_in(&self, id: &str) {
        self.set_eligible(id, true, "").await;
        let change = BusChange {
            standing: Standing::In,
            why: "back".into(),
            now: false,
        };
        self.coordinator
            .set_bus(&operator(), id, &change)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_passenger_that_only_fits_a_bus_in_maintenance_waits_and_names_it_766() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    fleet.put_in_maintenance("mars").await;
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    let reason = fleet.reason(passenger);
    assert!(
        reason.contains("waits for mars (in maintenance"),
        "{reason}"
    );
}

#[tokio::test]
async fn the_passenger_starts_when_the_bus_comes_back_from_maintenance_766() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    fleet.put_in_maintenance("mars").await;
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    fleet.check_in("mars").await;
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("mars"));
}

#[tokio::test]
async fn a_passenger_already_queued_survives_the_bus_going_into_maintenance_766() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    let running = fleet.submit("running", 14);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(running).as_deref(), Some("mars"));
    let waiting = fleet.submit("waiting", 14);
    fleet.tick().await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    fleet.put_in_maintenance("mars").await;
    fleet.tick().await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
}

#[tokio::test]
async fn a_passenger_too_big_for_the_bus_in_maintenance_too_is_unschedulable_766() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(12, 64))],
        &["small", "mars"],
    );
    fleet.put_in_maintenance("mars").await;
    let passenger = fleet.submit("huge", 16);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}

#[tokio::test]
async fn a_bus_in_maintenance_that_lacks_the_label_the_passenger_requires_does_not_hold_it_766() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    fleet.put_in_maintenance("mars").await;
    let mut request = request("labelled", 10);
    request.requires = vec!["big-disk".into()];
    let passenger = fleet
        .coordinator
        .submit(&alice(), &request)
        .unwrap()
        .ticket_id;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}
