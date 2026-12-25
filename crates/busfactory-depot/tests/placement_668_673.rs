use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::backend::{service_name, Backend};
use busfactory_depot_core::bus::{BusInfo, BusLoad};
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

fn load(io_pct: u32, cpu_pct: u32) -> BusLoad {
    BusLoad {
        cpu_pct,
        io_pct,
        memory_pct: 1,
        load1_x100: 100,
        cpu_busy_pct: None,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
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

    async fn bring_back(&self, id: &str) {
        self.set_eligible(id, true, "").await;
    }
}

#[tokio::test]
async fn a_small_passenger_goes_to_the_bus_with_the_most_room_left() {
    let fleet = fleet(&[("roomy", size(8, 16)), ("snug", size(2, 8))], &[]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert!(fleet
        .backend
        .spec(&service_name("local", passenger, 1))
        .is_some());
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("roomy"));
}

#[tokio::test]
async fn passengers_spread_over_equal_buses_instead_of_filling_the_first() {
    let fleet = fleet(&[("a", size(4, 8)), ("b", size(4, 8))], &[]);
    let first = fleet.submit("one", 1);
    let second = fleet.submit("two", 1);
    fleet.tick().await;
    let buses = [fleet.placed_on(first), fleet.placed_on(second)];
    assert_ne!(buses[0], buses[1], "{buses:?}");
}

#[tokio::test]
async fn a_bus_with_io_pressure_loses_to_a_calmer_one_with_a_little_less_room() {
    let fleet = fleet(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    fleet.coordinator.report_load("big", load(20, 0));
    fleet.coordinator.report_load("calm", load(0, 0));
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("calm"));
}

#[tokio::test]
async fn cpu_pressure_counts_for_less_than_io_pressure() {
    let fleet = fleet(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    fleet.coordinator.report_load("big", load(0, 6));
    fleet.coordinator.report_load("calm", load(0, 0));
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("big"));
}

#[tokio::test]
async fn a_stale_load_reading_does_not_move_a_passenger() {
    let fleet = fleet(&[("big", size(8, 16)), ("calm", size(6, 12))], &[]);
    fleet.coordinator.report_load("big", load(25, 0));
    fleet.clock.advance(5 * 60_000);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("big"));
}

#[tokio::test]
async fn the_queue_shows_the_score_of_each_bus_for_the_head_passenger() {
    let fleet = fleet_with(&[("big", size(8, 16)), ("tiny", size(1, 8))], &[], 1);
    fleet.coordinator.report_load("big", load(10, 4));
    fleet.submit("running", 1);
    fleet.tick().await;
    let head = fleet.submit("head", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    let queue = serde_json::to_value(fleet.coordinator.queue().await.unwrap()).unwrap();
    let text = queue.to_string();
    assert!(text.contains("\"score\""), "{text}");
    assert!(text.contains("\"io_pct\":10"), "{text}");
}

#[test]
fn the_fleet_has_placement_weights_with_the_documented_defaults() {
    let fleet = serde_json::to_value(DepotConfig::default().fleet).unwrap();
    assert_eq!(fleet["placement_io_weight"], 1.0);
    assert_eq!(fleet["placement_cpu_weight"], 0.5);
}

#[tokio::test]
async fn a_passenger_that_only_fits_on_a_bus_that_is_out_waits_and_names_it() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    fleet
        .take_out("mars", "no bus label depot.enabled=true")
        .await;
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    let reason = fleet.reason(passenger);
    assert!(
        reason.contains("waits for mars (out: no bus label depot.enabled=true)"),
        "{reason}"
    );
    fleet.bring_back("mars").await;
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("mars"));
}

#[tokio::test]
async fn a_passenger_too_big_for_every_bus_in_the_roster_is_still_unschedulable() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(12, 64))],
        &["small", "mars"],
    );
    fleet
        .take_out("mars", "no bus label depot.enabled=true")
        .await;
    let passenger = fleet.submit("huge", 16);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}

#[tokio::test]
async fn a_bus_outside_the_roster_does_not_keep_a_big_passenger_waiting() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small"],
    );
    fleet
        .take_out("mars", "no bus label depot.enabled=true")
        .await;
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}

#[tokio::test]
async fn a_roster_name_in_another_case_still_holds_a_big_passenger() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "MARS"],
    );
    fleet
        .take_out("mars", "no bus label depot.enabled=true")
        .await;
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    assert!(
        fleet.reason(passenger).contains("waits for mars"),
        "{}",
        fleet.reason(passenger)
    );
}

#[tokio::test]
async fn a_bus_removed_on_purpose_does_not_keep_a_big_passenger_waiting() {
    let fleet = fleet(
        &[("small", size(5, 16)), ("mars", size(27, 64))],
        &["small", "mars"],
    );
    fleet
        .take_out("mars", "no bus label depot.enabled=true")
        .await;
    let operator = Principal {
        name: "root".into(),
        operator: true,
    };
    let out = BusChange {
        standing: Standing::Out,
        why: "test".into(),
        now: false,
    };
    fleet
        .coordinator
        .set_bus(&operator, "mars", &out)
        .await
        .unwrap();
    let passenger = fleet.submit("big", 10);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}
