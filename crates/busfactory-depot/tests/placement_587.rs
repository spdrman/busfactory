use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{Driver, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, Platform, ResourceRequest, TicketId, TripId,
};
use serde_json::{json, Value};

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
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[(&str, ResourceRequest)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, total) in buses {
        backend.add_bus(id, *total);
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
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64, gib: u64) -> PassengerRequest {
    serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": gib * GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Fleet {
    async fn foreign(&self, cpus: u64, gib: u64) {
        let other = Launch {
            fleet: "other".into(),
            ticket_id: TicketId::new(),
            trip_id: TripId::new(),
            trip_number: 1,
            image: format!("registry.local/other@sha256:{}", "b".repeat(64)),
            command: vec!["sleep".into(), "infinity".into()],
            env: Default::default(),
            resources: size(cpus, gib),
            reserve_memory_bytes: None,
            pids_limit: 64,
            platform: Default::default(),
            bus: None,
            manifest: None,
            blobs: None,
            deadline_ms: None,
            sidecars: false,
            nested_engine: false,
            quiet_host: false,
            secrets: Vec::new(),
            gpus: 0,
            caches: Vec::new(),
            binds: Vec::new(),
        };
        self.backend.launch(&other).await.unwrap();
    }

    fn submit(&self, key: &str, cpus: u64, gib: u64) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, cpus, gib))
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn status(&self, passenger: TicketId) -> Value {
        serde_json::to_value(self.coordinator.status(&alice(), passenger).unwrap()).unwrap()
    }
}

fn placed_on<'a>(status: &'a Value, bus: &str) -> &'a Value {
    status["placement"]["buses"]
        .as_array()
        .unwrap_or_else(|| panic!("no placement: {status}"))
        .iter()
        .find(|n| n["bus"] == bus)
        .unwrap_or_else(|| panic!("no bus {bus}: {status}"))
}

fn kinds(bus: &Value) -> Vec<&str> {
    bus["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["kind"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_waiting_passenger_says_which_resource_is_short_on_which_bus() {
    let fleet = fleet(&[("small-cpu", size(4, 16)), ("small-memory", size(16, 2))]);
    fleet.foreign(3, 1).await;
    let passenger = fleet.submit("a", 2, 4);
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(status["state"], "queued");
    assert_eq!(kinds(placed_on(&status, "small-cpu")), ["cpu"]);
    let cpu = &placed_on(&status, "small-cpu")["blockers"][0];
    assert_eq!(cpu["wanted_nano_cpus"], 2_000_000_000u64);
    assert_eq!(cpu["free_nano_cpus"], 1_000_000_000u64);
    assert_eq!(kinds(placed_on(&status, "small-memory")), ["memory"]);
    let memory = &placed_on(&status, "small-memory")["blockers"][0];
    assert_eq!(memory["wanted_bytes"], 4 * GIB);
    assert_eq!(memory["free_bytes"], 2 * GIB);
}

#[tokio::test]
async fn a_bus_that_could_take_the_passenger_has_no_blockers() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let first = fleet.submit("a", 4, 4);
    let second = fleet.submit("b", 4, 4);
    fleet.tick().await;
    assert_eq!(fleet.status(first)["state"], "running");
    assert!(fleet.status(first).get("placement").is_none());
    let waiting = fleet.status(second);
    assert_eq!(kinds(placed_on(&waiting, "w1")), ["cpu"]);
}

#[tokio::test]
async fn the_queue_position_counts_the_passengers_ahead() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let running = fleet.submit("a", 4, 4);
    let next = fleet.submit("b", 4, 4);
    let after = fleet.submit("c", 4, 4);
    fleet.tick().await;
    assert_eq!(fleet.status(running)["state"], "running");
    assert_eq!(fleet.status(next)["placement"]["queue_position"], 1);
    assert_eq!(fleet.status(after)["placement"]["queue_position"], 2);
}

#[tokio::test]
async fn a_bus_of_the_other_platform_or_not_in_the_fleet_or_down_says_so() {
    let fleet = fleet(&[("amd", size(2, 4))]);
    let bus = |id: &str, arch, eligible, availability| BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible,
        availability,
        total: size(16, 32),
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
    };
    fleet
        .backend
        .add_bus_info(bus("arm", Arch::Arm64, true, Availability::Ready));
    fleet
        .backend
        .add_bus_info(bus("outside", Arch::Amd64, false, Availability::Ready));
    fleet
        .backend
        .add_bus_info(bus("down", Arch::Amd64, true, Availability::Down));
    fleet.foreign(2, 1).await;
    let passenger = fleet.submit("a", 2, 2);
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(status["state"], "queued");
    assert_eq!(kinds(placed_on(&status, "arm")), ["platform"]);
    assert_eq!(
        placed_on(&status, "arm")["blockers"][0]["wanted"]["arch"],
        "amd64"
    );
    assert_eq!(
        placed_on(&status, "arm")["blockers"][0]["bus"]["arch"],
        "arm64"
    );
    assert_eq!(kinds(placed_on(&status, "outside")), ["not_eligible"]);
    assert_eq!(kinds(placed_on(&status, "down")), ["not_ready"]);
    assert_eq!(kinds(placed_on(&status, "amd")), ["cpu"]);
}

#[tokio::test]
async fn list_shows_reserved_against_total_for_every_bus() {
    let fleet = fleet(&[("w1", size(4, 8)), ("w2", size(8, 16))]);
    fleet.foreign(3, 2).await;
    fleet.tick().await;
    let page = serde_json::to_value(
        fleet
            .coordinator
            .list(&alice(), &ListQuery::default())
            .unwrap(),
    )
    .unwrap();
    let buses = page["buses"].as_array().unwrap();
    assert_eq!(buses.len(), 2);
    let busy = buses
        .iter()
        .find(|w| w["reserved"]["nano_cpus"] == 3_000_000_000u64)
        .unwrap_or_else(|| panic!("{page}"));
    assert!(busy["total"]["nano_cpus"].as_u64().unwrap() >= 3_000_000_000);
}
