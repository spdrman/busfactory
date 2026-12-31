#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, ResourceRequest, TicketId, TripId};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;
const ENGINE: &str = "[fleet]\nbus_engines = { w1 = \"tcp://127.0.0.1:1\" }\n";

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet(bus_url: Option<&str>, buses: &str) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 16_000_000_000,
            memory_bytes: 32 * GIB,
        },
    );
    let mut config = DepotConfig::parse(buses).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = bus_url.map(str::to_string);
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

async fn handed_over(fleet: &Fleet) -> Launch {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    let passenger = fleet.coordinator.submit(&who, &request).unwrap().ticket_id;
    fleet.coordinator.reconcile().await.unwrap();
    fleet.coordinator.reconcile().await.unwrap();
    fleet
        .backend
        .spec(&service_name("local", passenger, 1))
        .expect("the passenger was handed over")
}

#[tokio::test]
async fn a_runner_passenger_gets_its_own_work_volume_at_work() {
    let fleet = fleet(Some("https://coordinator.local:8787"), ENGINE);
    let spec = handed_over(&fleet).await;
    let work: Vec<_> = spec.caches.iter().filter(|m| m.target == "/work").collect();
    assert_eq!(work.len(), 1, "{:?}", spec.caches);
    assert_eq!(work[0].volume, format!("depot-work-{}", spec.trip_id));
    assert_eq!(spec.env["DEPOT_WORK_DIR"], "/work");
}

#[tokio::test]
async fn a_runner_fleet_that_cannot_reach_the_bus_engine_creates_no_work_volume() {
    let fleet = fleet(Some("https://coordinator.local:8787"), "");
    let spec = handed_over(&fleet).await;
    assert!(
        spec.caches.iter().all(|m| m.target != "/work"),
        "{:?}",
        spec.caches
    );
    assert!(!spec.env.contains_key("DEPOT_WORK_DIR"));
    assert!(!spec.env.contains_key("DEPOT_WORK_OWNED"));
}

#[tokio::test]
async fn a_bus_the_clean_up_can_reach_gets_a_work_volume_without_bus_engines() {
    use busfactory_depot::cleanup::{Janitor, Policy};
    let fleet = fleet(Some("https://coordinator.local:8787"), "");
    let buses = busfactory_depot::cleanup_docker::connect(
        &std::collections::BTreeMap::from([("w1".to_string(), "tcp://127.0.0.1:1".to_string())]),
        "local",
    )
    .unwrap();
    fleet.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 0,
            fleet_repos: Vec::new(),
        },
    });
    let spec = handed_over(&fleet).await;
    assert_eq!(
        spec.caches.iter().filter(|m| m.target == "/work").count(),
        1
    );
}

#[tokio::test]
async fn a_fleet_without_runners_gets_no_work_volume() {
    let fleet = fleet(None, "");
    let spec = handed_over(&fleet).await;
    assert!(
        spec.caches.iter().all(|m| m.target != "/work"),
        "{:?}",
        spec.caches
    );
    assert!(!spec.env.contains_key("DEPOT_WORK_DIR"));
}

#[tokio::test]
async fn the_bus_the_passenger_lands_on_decides_how_the_work_volume_is_made() {
    let buses = format!(
        "[buses.w1]\nwork_volume = {{ type = \"ext4\", device = \"/dev/sdc1\" }}\n{ENGINE}"
    );
    let fleet = fleet(Some("https://coordinator.local:8787"), &buses);
    let spec = handed_over(&fleet).await;
    let work = spec
        .caches
        .iter()
        .find(|m| m.target == "/work")
        .expect("a work volume");
    let options = serde_json::to_value(work).unwrap();
    assert_eq!(options["options"]["device"], "/dev/sdc1", "{options}");
    assert_eq!(options["options"]["type"], "ext4");
}

#[tokio::test]
async fn a_bus_with_no_declaration_gets_a_plain_volume() {
    let buses = format!("[buses.other]\ndisk = \"1GiB\"\n{ENGINE}");
    let fleet = fleet(Some("https://coordinator.local:8787"), &buses);
    let spec = handed_over(&fleet).await;
    let work = spec
        .caches
        .iter()
        .find(|m| m.target == "/work")
        .expect("a work volume");
    assert!(serde_json::to_value(work).unwrap()["options"].is_null());
}

fn work_spec(trip: TripId) -> Launch {
    let mount = json!({
        "volume": format!("depot-work-{trip}"),
        "target": "/work",
        "options": {"type": "tmpfs", "device": "tmpfs", "o": "size=2g"},
    });
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: trip,
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["depot-runner".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB,
        },
        reserve_memory_bytes: None,
        binds: Vec::new(),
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
        caches: vec![serde_json::from_value(mount).unwrap()],
    }
}

#[tokio::test]
async fn swarm_makes_the_work_volume_with_the_buses_local_driver_options() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    let trip = TripId::new();
    backend.launch(&work_spec(trip)).await.unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    let mount = &sent["TaskTemplate"]["ContainerSpec"]["Mounts"][0];
    assert_eq!(mount["Source"], format!("depot-work-{trip}"));
    assert_eq!(mount["Target"], "/work");
    let driver = &mount["VolumeOptions"]["DriverConfig"];
    assert_eq!(driver["Name"], "local");
    assert_eq!(driver["Options"]["o"], "size=2g");
    assert_eq!(driver["Options"]["type"], "tmpfs");
    assert_eq!(mount["VolumeOptions"]["Labels"]["depot.work"], "true");
    assert!(mount["VolumeOptions"]["Labels"]["depot.cache"].is_null());
}

#[tokio::test]
async fn removing_the_service_removes_its_work_volume_from_the_bus() {
    let trip = TripId::new();
    let name = "depot-local-passenger-1";
    let live = service(
        name,
        json!({"depot.managed": "true", "depot.fleet": "local", "depot.trip": trip.to_string()}),
    );
    let mut finished = task(&live, "complete", "n1", "");
    finished["DesiredState"] = json!("shutdown");
    let engine: Shared = Arc::new(Mutex::new(Api::default()));
    let engine_address = docker_api::serve(engine.clone()).await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        services: vec![live],
        tasks: vec![finished],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    backend.stop(name).await.unwrap();
    assert_eq!(
        engine.lock().unwrap().removed_volumes,
        [format!("depot-work-{trip}")]
    );
}
