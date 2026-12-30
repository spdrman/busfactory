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
use rusqlite::Connection;
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const ENGINE: &str = "[fleet]\nbus_engines = { w1 = \"tcp://127.0.0.1:1\" }\n";

struct Fleet {
    dir: tempfile::TempDir,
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        dir,
        backend,
        coordinator,
    }
}

fn person(name: &str) -> Principal {
    Principal {
        name: name.into(),
        operator: false,
    }
}

fn request(id: &str, extra: Value) -> PassengerRequest {
    let mut body = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": id,
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

impl Fleet {
    async fn start(&self, who: &str, id: &str, extra: Value) -> (TicketId, Launch) {
        let passenger = self
            .coordinator
            .submit(&person(who), &request(id, extra))
            .unwrap()
            .ticket_id;
        for _ in 0..4 {
            self.coordinator.reconcile().await.unwrap();
        }
        let spec = self
            .backend
            .spec(&service_name("local", passenger, 1))
            .expect("the passenger was handed over");
        (passenger, spec)
    }

    async fn run(&self, who: &str, id: &str, extra: Value) -> Launch {
        self.start(who, id, extra).await.1
    }

    async fn cancel(&self, who: &str, passenger: TicketId) {
        self.coordinator.cancel(&person(who), passenger).unwrap();
        for _ in 0..4 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn rows(&self) -> Vec<(String, String, String, String)> {
        let db = Connection::open(self.dir.path().join("state").join("journal.sqlite")).unwrap();
        let mut statement = db
            .prepare(
                "SELECT principal, key, bus, volume FROM cache_key_buses ORDER BY principal, key",
            )
            .unwrap();
        statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn keep(spec: &Launch) -> Vec<&busfactory_depot_core::cache::CacheMount> {
    spec.caches.iter().filter(|m| m.target == "/work").collect()
}

const URL: &str = "https://coordinator.local:8787";

#[tokio::test]
async fn a_keyed_runner_passenger_mounts_a_kept_volume_at_work_697() {
    let fleet = fleet(Some(URL), ENGINE);
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    let work = keep(&spec);
    assert_eq!(work.len(), 1, "{:?}", spec.caches);
    assert!(
        work[0].volume.starts_with("depot-keep-"),
        "{}",
        work[0].volume
    );
    assert!(!work[0].volume.contains("feature-x"), "{}", work[0].volume);
    assert_eq!(spec.env["DEPOT_WORK_DIR"], "/work");
    assert_eq!(spec.env["DEPOT_KEEP_WORK"], "1");
    assert!(!spec.env.contains_key("DEPOT_WORK_OWNED"));
}

#[tokio::test]
async fn an_unkeyed_passenger_still_gets_its_own_work_volume_697() {
    let fleet = fleet(Some(URL), ENGINE);
    let spec = fleet.run("alice", "k", json!({})).await;
    let work = keep(&spec);
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].volume, format!("depot-work-{}", spec.trip_id));
    assert!(!spec.env.contains_key("DEPOT_KEEP_WORK"));
}

#[tokio::test]
async fn two_passengers_on_a_key_get_the_same_volume_and_other_keys_and_principals_get_their_own_697(
) {
    let fleet = fleet(Some(URL), ENGINE);
    let (passenger, first) = fleet
        .start("alice", "a", json!({"cache_key": "feature-x"}))
        .await;
    fleet.cancel("alice", passenger).await;
    let second = fleet
        .run("alice", "b", json!({"cache_key": "feature-x"}))
        .await;
    assert_ne!(first.trip_id, second.trip_id);
    assert_eq!(keep(&first)[0].volume, keep(&second)[0].volume);
    let other_key = fleet
        .run("alice", "c", json!({"cache_key": "feature-y"}))
        .await;
    let other_owner = fleet
        .run("bob", "d", json!({"cache_key": "feature-x"}))
        .await;
    assert_ne!(keep(&other_key)[0].volume, keep(&first)[0].volume);
    assert_ne!(keep(&other_owner)[0].volume, keep(&first)[0].volume);
}

#[tokio::test]
async fn a_keyed_passenger_on_a_bus_that_cannot_be_cleaned_runs_without_a_kept_volume_697() {
    let fleet = fleet(Some(URL), "");
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    assert!(keep(&spec).is_empty(), "{:?}", spec.caches);
    assert!(!spec.env.contains_key("DEPOT_KEEP_WORK"));
    assert!(fleet.rows().is_empty());
}

#[tokio::test]
async fn a_fleet_without_runners_keeps_nothing_697() {
    let fleet = fleet(None, ENGINE);
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    assert!(keep(&spec).is_empty());
}

#[tokio::test]
async fn the_bus_that_holds_the_volume_is_recorded_in_the_journal_697() {
    let fleet = fleet(Some(URL), ENGINE);
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    let volume = keep(&spec)[0].volume.clone();
    assert_eq!(
        fleet.rows(),
        [(
            "alice".to_string(),
            "feature-x".to_string(),
            "w1".to_string(),
            volume
        )]
    );
}

#[tokio::test]
async fn a_bus_whose_work_volume_is_a_device_gives_no_kept_volume_because_every_key_would_share_it_697(
) {
    let buses = format!(
        "[buses.w1]\nwork_volume = {{ type = \"ext4\", device = \"/dev/sdc1\" }}\n{ENGINE}"
    );
    let fleet = fleet(Some(URL), &buses);
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    let work = keep(&spec);
    assert_eq!(work.len(), 1, "{:?}", spec.caches);
    assert!(
        work[0].volume.starts_with("depot-work-"),
        "{}",
        work[0].volume
    );
    assert!(!spec.env.contains_key("DEPOT_KEEP_WORK"));
    assert_eq!(
        spec.env.get("DEPOT_WORK_OWNED").map(String::as_str),
        Some("1")
    );
    assert!(fleet.rows().is_empty());
}

#[tokio::test]
async fn options_that_name_no_device_still_make_a_volume_per_key_697() {
    let buses =
        format!("[buses.w1]\nwork_volume = {{ type = \"tmpfs\", o = \"size=2g\" }}\n{ENGINE}");
    let fleet = fleet(Some(URL), &buses);
    let spec = fleet
        .run("alice", "k", json!({"cache_key": "feature-x"}))
        .await;
    let options = serde_json::to_value(keep(&spec)[0]).unwrap();
    assert!(keep(&spec)[0].volume.starts_with("depot-keep-"));
    assert_eq!(options["options"]["o"], "size=2g", "{options}");
}

fn keep_spec(trip: TripId, volume: &str) -> Launch {
    let mount = json!({"volume": volume, "target": "/work"});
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
async fn swarm_labels_a_kept_volume_as_kept_and_not_as_work_or_cache_697() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    backend
        .launch(&keep_spec(
            TripId::new(),
            "depot-keep-local-alice-0123456789ab",
        ))
        .await
        .unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    let labels = &sent["TaskTemplate"]["ContainerSpec"]["Mounts"][0]["VolumeOptions"]["Labels"];
    assert_eq!(labels["depot.keep"], "true", "{labels}");
    assert!(labels["depot.work"].is_null());
    assert!(labels["depot.cache"].is_null());
}

#[tokio::test]
async fn removing_a_keyed_service_leaves_the_kept_volume_on_the_bus_697() {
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
    let removed = engine.lock().unwrap().removed_volumes.clone();
    assert!(
        removed.iter().all(|v| !v.starts_with("depot-keep-")),
        "{removed:?}"
    );
}

#[tokio::test]
async fn the_clean_up_after_a_task_leaves_the_kept_volume_its_container_mounted_697() {
    use busfactory_depot::cleanup::after_task;
    use busfactory_depot::cleanup_docker::connect;
    let service = "depot-local-j1-1";
    let api: Shared = Arc::new(Mutex::new(Api {
        containers: vec![json!({
            "Id": "c1",
            "Names": ["/c1"],
            "Labels": {"com.docker.swarm.service.name": service},
            "Mounts": [{"Name": "depot-keep-local-alice-0123456789ab", "Type": "volume"}],
            "SizeRw": 0
        })],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let bus = connect(
        &std::collections::BTreeMap::from([("n1".to_string(), address)]),
        "local",
    )
    .unwrap()
    .remove("n1")
    .unwrap();
    after_task(bus.as_ref(), service).await.unwrap();
    assert!(api.lock().unwrap().removed_volumes.is_empty());
}
