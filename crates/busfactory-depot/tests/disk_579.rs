use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::{disk_from_labels, DiskInfo};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{Bus, DepotConfig, Image, PassengerSpec, Profile};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Availability, Blocker, ErrorCode, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;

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

fn fleet_with(change: impl FnOnce(&mut DepotConfig)) -> Fleet {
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
    config.buses.insert(
        "w1".into(),
        Bus {
            disk: Some("20GiB".into()),
            ..Bus::default()
        },
    );
    change(&mut config);
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, disk_gib: Option<u64>) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "disk_bytes": disk_gib.map(|g| g * GIB),
    }))
    .unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, disk_gib: Option<u64>) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, disk_gib))
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_buses_disk_budget_is_reserved_by_each_passenger_and_never_oversold() {
    let fleet = fleet_with(|_| {});
    let passengers: Vec<TicketId> = ["a", "b", "c"]
        .iter()
        .map(|k| fleet.submit(k, Some(8)))
        .collect();
    fleet.tick().await;
    assert_eq!(fleet.state(passengers[0]), PassengerState::Running);
    assert_eq!(fleet.state(passengers[1]), PassengerState::Running);
    assert_eq!(fleet.state(passengers[2]), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 2);
    let placement = fleet
        .coordinator
        .status(&alice(), passengers[2])
        .unwrap()
        .placement
        .unwrap();
    assert!(placement
        .buses
        .iter()
        .any(|n| n.bus == "w1" && n.blockers.iter().any(|b| matches!(b, Blocker::Disk { .. }))));

    let name = busfactory_depot_core::driver::service_name("local", passengers[0], 1);
    fleet.backend.finish(&name, 0);
    fleet.tick().await;
    assert_eq!(fleet.state(passengers[2]), PassengerState::Running);
}

#[tokio::test]
async fn a_passenger_without_a_disk_request_reserves_none() {
    let fleet = fleet_with(|_| {});
    for key in ["a", "b", "c", "d"] {
        fleet.submit(key, None);
    }
    fleet.tick().await;
    assert_eq!(fleet.backend.creates(), 4);
}

#[tokio::test]
async fn a_passenger_bigger_than_every_budget_is_unschedulable_and_says_disk() {
    let fleet = fleet_with(|_| {});
    let passenger = fleet.submit("big", Some(30));
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let why = fleet
        .coordinator
        .status(&alice(), passenger)
        .unwrap()
        .reason
        .unwrap();
    assert!(why.contains("disk"), "{why}");
    assert_eq!(fleet.backend.creates(), 0);
}

#[tokio::test]
async fn the_buses_list_shows_the_budget_and_what_is_reserved() {
    let fleet = fleet_with(|_| {});
    fleet.submit("a", Some(8));
    fleet.submit("b", Some(4));
    fleet.tick().await;
    let reply = fleet.coordinator.buses().await;
    let disk = reply.buses[0].disk.expect("a disk view");
    assert_eq!(disk.budget, Some(20 * GIB));
    assert_eq!(disk.reserved, 12 * GIB);
    let lines = bus_lines(&reply);
    assert!(lines[0].contains("DISK"), "{}", lines[0]);
    assert!(lines[1].contains("12GiB/20GiB"), "{}", lines[1]);
}

#[tokio::test]
async fn a_bus_below_the_free_space_floor_takes_no_new_passengers_and_says_why() {
    let fleet = fleet_with(|_| {});
    fleet.backend.set_disk("w1", 5 * GIB, 100 * GIB);
    let passenger = fleet.submit("a", None);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 0);
    let reply = fleet.coordinator.buses().await;
    assert_eq!(reply.buses[0].availability, Availability::Draining);
    let why = reply.buses[0].availability_reason.clone().unwrap();
    assert!(why.contains("5GiB") && why.contains("floor"), "{why}");

    fleet.backend.set_disk("w1", 50 * GIB, 100 * GIB);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn the_floor_is_a_percentage_and_a_byte_count_and_either_one_trips_it() {
    let fleet = fleet_with(|c| {
        c.limits.disk_floor_percent = 30;
        c.limits.disk_floor_bytes = Some("1GiB".into());
    });
    fleet.backend.set_disk("w1", 25 * GIB, 100 * GIB);
    let passenger = fleet.submit("a", None);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);

    let by_bytes = fleet_with(|c| {
        c.limits.disk_floor_percent = 1;
        c.limits.disk_floor_bytes = Some("30GiB".into());
    });
    by_bytes.backend.set_disk("w1", 25 * GIB, 1000 * GIB);
    let passenger = by_bytes.submit("a", None);
    by_bytes.tick().await;
    assert_eq!(by_bytes.state(passenger), PassengerState::Queued);
}

#[test]
fn the_floor_names_the_numbers_and_unknown_space_never_blocks() {
    let known = DiskInfo {
        free: Some(5 * GIB),
        total: Some(100 * GIB),
        ..Default::default()
    };
    let why = known.below_floor(10, 2 * GIB).unwrap();
    assert!(
        why.contains("5GiB") && why.contains("100GiB") && why.contains("10%"),
        "{why}"
    );
    assert_eq!(known.below_floor(4, 2 * GIB), None);
    assert_eq!(DiskInfo::default().below_floor(90, 90 * GIB), None);
}

#[test]
fn the_free_space_comes_from_bus_labels() {
    let labels = std::collections::HashMap::from([
        ("depot.disk_free".to_string(), (7 * GIB).to_string()),
        ("depot.disk_total".to_string(), (70 * GIB).to_string()),
    ]);
    let disk = disk_from_labels(&labels).unwrap();
    assert_eq!((disk.free, disk.total), (Some(7 * GIB), Some(70 * GIB)));
    let broken =
        std::collections::HashMap::from([("depot.disk_free".to_string(), "lots".to_string())]);
    assert_eq!(disk_from_labels(&broken), None);
    assert_eq!(disk_from_labels(&Default::default()), None);
}

#[test]
fn a_profile_or_a_flag_carries_the_disk_and_the_fleet_can_cap_it() {
    let mut config = DepotConfig::default();
    config.profiles.insert(
        "heavy".into(),
        Profile {
            cpu: "2".into(),
            memory: "4GiB".into(),
            reserve_memory: None,
            execution_timeout_seconds: 600,
            image: None,
            disk: Some("10GiB".into()),
            requires: Vec::new(),
            caches: Vec::new(),
            gpus: 0,
            retries: 0,
            cache_key: None,
            platform: None,
            estimate: None,
            disk_use: Default::default(),
            queue: None,
        },
    );
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let spec = |disk: Option<&str>| PassengerSpec {
        argv: vec!["true".into()],
        profile: Some("heavy".into()),
        disk: disk.map(str::to_owned),
        ..Default::default()
    };
    assert_eq!(
        config.request(spec(None)).unwrap().disk_bytes,
        Some(10 * GIB)
    );
    assert_eq!(
        config.request(spec(Some("3GiB"))).unwrap().disk_bytes,
        Some(3 * GIB)
    );
    let bad = config.request(spec(Some("lots"))).unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidResourceRequest);

    config.limits.max_disk = Some("5GiB".into());
    let over = config.request(spec(None)).unwrap();
    assert_eq!(
        config.admit(&over).unwrap_err().code,
        ErrorCode::ResourceCapExceeded
    );
    let fine = config.request(spec(Some("5GiB"))).unwrap();
    assert!(config.admit(&fine).is_ok());
}

#[test]
fn a_budget_that_is_not_a_size_is_a_config_error() {
    let error = DepotConfig::parse("[buses.mercury]\ndisk = \"lots\"\n").unwrap_err();
    assert!(error.message.contains("buses.mercury"), "{}", error.message);
    assert!(DepotConfig::parse("[buses.mercury]\ndisk = \"80GiB\"\n").is_ok());
    let floor = DepotConfig::parse("[limits]\ndisk_floor_percent = 101\n").unwrap_err();
    assert!(
        floor.message.contains("disk_floor_percent"),
        "{}",
        floor.message
    );
}

#[tokio::test]
async fn the_budget_cell_and_the_budget_left_reason_read_in_gib_1043() {
    let fleet = fleet_with(|config| {
        config.buses.get_mut("w1").unwrap().disk = Some("9728MiB".into());
    });
    fleet.submit("a", Some(8));
    let waiting = fleet.submit("b", Some(4));
    fleet.tick().await;
    let table = bus_lines(&fleet.coordinator.buses().await).join("\n");
    assert!(table.contains("8GiB/9.5GiB"), "{table}");
    let why = fleet
        .coordinator
        .status(&alice(), waiting)
        .unwrap()
        .reason
        .unwrap();
    assert!(
        why.contains("disk (wants 4GiB, budget left 1.5GiB)"),
        "{why}"
    );
}
