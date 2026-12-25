use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::{BusLoad, CpuInfo, Hardware};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

fn size(cpus: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: 16 * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn load(cpu_pct: u32, busy: Option<u32>, load1_x100: u32) -> BusLoad {
    BusLoad {
        cpu_pct,
        io_pct: 0,
        memory_pct: 1,
        load1_x100,
        cpu_busy_pct: busy,
    }
}

fn threads(n: u32) -> Hardware {
    Hardware {
        cpu: Some(CpuInfo {
            model: None,
            cores: None,
            threads: Some(n),
        }),
        ..Hardware::default()
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[(&str, u64)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, cpus) in buses {
        backend.add_bus(id, size(*cpus));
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
    config.fleet.max_outstanding_services = 1;
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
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

    fn placed_on(&self, passenger: TicketId) -> Option<String> {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .bus_id
    }

    fn audited(&self, kind: &str) -> Vec<serde_json::Value> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == kind)
            .map(|e| serde_json::json!({ "subject": e.subject, "detail": e.detail }))
            .collect()
    }

    async fn read_after_ten_seconds(&self, busy: u32) {
        self.clock.advance(10_000);
        self.coordinator
            .report_load("mars", load(92, Some(busy), 700));
        self.coordinator.reconcile().await.unwrap();
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }
}

#[tokio::test]
async fn a_throttled_but_mostly_idle_bus_takes_a_passenger() {
    let fleet = fleet(&[("mars", 27)]);
    fleet
        .coordinator
        .report_load("mars", load(92, Some(29), 700));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.coordinator.buses().await.buses[0].held_back, None);
}

#[tokio::test]
async fn a_bus_that_is_really_busy_is_held_back_with_both_numbers() {
    let fleet = fleet(&[("mars", 27)]);
    fleet
        .coordinator
        .report_load("mars", load(92, Some(95), 700));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    let buses = fleet.coordinator.buses().await.buses;
    assert_eq!(
        buses[0].held_back.as_deref(),
        Some("cpu 95% busy, pressure 92%")
    );
    let reason = fleet
        .coordinator
        .status(&alice(), passenger)
        .unwrap()
        .reason
        .unwrap_or_default();
    assert!(
        reason.contains("held back") && reason.contains("95% busy"),
        "{reason}"
    );
}

#[tokio::test]
async fn an_old_guard_with_a_load_under_the_thread_count_takes_a_passenger() {
    let fleet = fleet(&[("mars", 27)]);
    fleet.coordinator.report_hardware("mars", threads(28));
    fleet.coordinator.report_load("mars", load(92, None, 700));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn an_old_guard_with_a_load_over_the_thread_count_is_held_back() {
    let fleet = fleet(&[("mars", 27)]);
    fleet.coordinator.report_hardware("mars", threads(28));
    fleet.coordinator.report_load("mars", load(92, None, 3100));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    let held = fleet.coordinator.buses().await.buses[0]
        .held_back
        .clone()
        .unwrap_or_default();
    assert!(
        held.contains("pressure 92%") && held.contains("28 threads"),
        "{held}"
    );
}

#[tokio::test]
async fn the_score_of_a_throttled_but_idle_bus_beats_a_truly_busy_one() {
    let fleet = fleet(&[("a-busy", 8), ("z-throttled", 8)]);
    fleet
        .coordinator
        .report_load("a-busy", load(5, Some(70), 100));
    fleet
        .coordinator
        .report_load("z-throttled", load(70, Some(10), 100));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("z-throttled"));
}

#[tokio::test]
async fn an_old_guards_cpu_pressure_does_not_lower_its_score() {
    let fleet = fleet(&[("a-big", 8), ("z-small", 6)]);
    fleet.coordinator.report_load("a-big", load(70, None, 100));
    fleet.coordinator.report_load("z-small", load(0, None, 100));
    let passenger = fleet.submit("a");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("a-big"));
}

#[tokio::test]
async fn buses_and_the_queue_name_both_figures() {
    let fleet = fleet(&[("mars", 2)]);
    fleet
        .coordinator
        .report_load("mars", load(92, Some(29), 700));
    fleet.submit("running");
    fleet.tick().await;
    let head = fleet.submit("head");
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    let reply = fleet.coordinator.buses().await;
    let lines = bus_lines(&reply).join("\n");
    assert!(lines.contains("cpu 29% busy, pressure 92%"), "{lines}");
    let queue = serde_json::to_string(&fleet.coordinator.queue().await.unwrap()).unwrap();
    assert!(queue.contains("\"cpu_busy_pct\":29"), "{queue}");
}

#[tokio::test]
async fn the_start_and_end_of_a_hold_back_go_into_the_audit_once_each() {
    let fleet = fleet(&[("mars", 27)]);
    let entries = |kind: &str| fleet.audited(kind);
    fleet
        .coordinator
        .report_load("mars", load(92, Some(95), 700));
    fleet.tick().await;
    let started = entries("hold_back_start");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["subject"], "mars");
    assert_eq!(started[0]["detail"]["reason"], "cpu 95% busy, pressure 92%");
    assert_eq!(started[0]["detail"]["cpu_busy_pct"], 95);
    assert_eq!(started[0]["detail"]["cpu_pct"], 92);
    assert!(entries("hold_back_end").is_empty());
    for _ in 0..12 {
        fleet.read_after_ten_seconds(20).await;
    }
    let ended = entries("hold_back_end");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["subject"], "mars");
    assert_eq!(ended[0]["detail"]["reason"], "cpu 95% busy, pressure 92%");
    assert_eq!(entries("hold_back_start").len(), 1);
}

#[tokio::test]
async fn a_reading_that_swings_around_the_limit_is_one_entry_pair_and_not_one_per_swing() {
    let fleet = fleet(&[("mars", 27)]);
    for _ in 0..20 {
        fleet.read_after_ten_seconds(95).await;
        fleet.read_after_ten_seconds(70).await;
    }
    assert_eq!(fleet.audited("hold_back_start").len(), 1);
    assert!(fleet.audited("hold_back_end").is_empty());
    for _ in 0..12 {
        fleet.read_after_ten_seconds(20).await;
    }
    let ended = fleet.audited("hold_back_end");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["detail"]["held_ms"], 380_000);
    assert_eq!(ended[0]["detail"]["cpu_busy_pct"], 20);
}

#[tokio::test]
async fn a_held_passenger_is_not_journalled_again_for_every_new_reading() {
    let fleet = fleet(&[("mars", 27)]);
    fleet
        .coordinator
        .report_load("mars", load(92, Some(95), 700));
    fleet.submit("a");
    fleet.tick().await;
    let before = fleet.coordinator.journal_commits();
    fleet
        .coordinator
        .report_load("mars", load(88, Some(97), 810));
    fleet.tick().await;
    assert_eq!(fleet.coordinator.journal_commits(), before);
}
