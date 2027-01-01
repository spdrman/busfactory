use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::Hardware;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for id in ["plain", "mercury"] {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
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
    for (bus, model) in [
        ("plain", "Intel(R) Xeon(R) Gold 6130"),
        ("mercury", "Apple M2 Pro"),
    ] {
        let hardware: Hardware =
            serde_json::from_value(serde_json::json!({"cpu": {"model": model, "cores": 8}}))
                .unwrap();
        coordinator.report_hardware(bus, hardware);
    }
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "bench"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
            "requires": requires,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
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

    fn placed_on(&self, passenger: TicketId) -> Option<Launch> {
        self.backend.spec(&service_name("local", passenger, 1))
    }

    fn lands_on(&self, passenger: TicketId, bus: &str) -> bool {
        self.placed_on(passenger)
            .is_some_and(|spec| spec.bus.as_deref() == Some(bus))
    }
}

#[tokio::test]
async fn a_passenger_pinned_to_a_bus_lands_only_there_even_when_another_is_free_947() {
    let fleet = fleet();
    let first = fleet.submit("first", 1, &["bus:mercury"]);
    let second = fleet.submit("second", 1, &["bus:plain"]);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "mercury"));
    assert!(fleet.lands_on(second, "plain"));
}

#[tokio::test]
async fn a_pinned_passenger_waits_for_its_bus_instead_of_taking_another_947() {
    let fleet = fleet();
    let fill = fleet.submit("fill", 4, &["bus:mercury"]);
    fleet.tick().await;
    assert!(fleet.lands_on(fill, "mercury"));
    let waiting = fleet.submit("waiting", 1, &["bus:mercury"]);
    fleet.tick().await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    assert!(fleet.placed_on(waiting).is_none());
}

#[tokio::test]
async fn a_cpu_model_filters_the_buses_by_what_they_report_947() {
    let fleet = fleet();
    let apple = fleet.submit("apple", 1, &["cpu:apple-m2"]);
    let xeon = fleet.submit("xeon", 1, &["cpu:xeon"]);
    fleet.tick().await;
    assert!(fleet.lands_on(apple, "mercury"));
    assert!(fleet.lands_on(xeon, "plain"));
}

#[tokio::test]
async fn a_cpu_model_no_bus_reports_is_unschedulable_and_names_the_label_947() {
    let fleet = fleet();
    let passenger = fleet.submit("epyc", 1, &["cpu:epyc"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    assert!(fleet.placed_on(passenger).is_none());
    let reason = fleet.reason(passenger);
    assert!(reason.contains("cpu:epyc"), "{reason}");
}

#[tokio::test]
async fn a_bus_no_fleet_member_is_named_is_unschedulable_and_names_the_label_947() {
    let fleet = fleet();
    let passenger = fleet.submit("ghost", 1, &["bus:ghost"]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let reason = fleet.reason(passenger);
    assert!(reason.contains("bus:ghost"), "{reason}");
}

#[tokio::test]
async fn the_buses_list_shows_the_cpu_each_bus_reports_947() {
    let fleet = fleet();
    fleet.tick().await;
    let reply = fleet.coordinator.buses().await;
    let lines = bus_lines(&reply);
    let mercury = lines.iter().find(|l| l.starts_with("mercury")).unwrap();
    assert!(mercury.contains("Apple M2 Pro"), "{mercury}");
    assert!(mercury.contains("8 cores"), "{mercury}");
    let plain = lines.iter().find(|l| l.starts_with("plain")).unwrap();
    assert!(plain.contains("Xeon"), "{plain}");
}
