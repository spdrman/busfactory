#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::cache::CacheMount;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, Profile};
use busfactory_depot_core::driver::{service_name, Driver, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, ResourceRequest, TicketId, TripId};
use docker_api::{bus, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

fn principal(name: &str) -> Principal {
    Principal {
        name: name.into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet(bus_url: Option<&str>) -> Fleet {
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
    let mut config = DepotConfig::default();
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
    config.profiles.insert(
        "cached".into(),
        Profile {
            cpu: "1".into(),
            memory: "1GiB".into(),
            execution_timeout_seconds: 600,
            image: None,
            reserve_memory: None,
            requires: Vec::new(),
            gpus: 0,
            retries: 0,
            cache_key: None,
            platform: None,
            estimate: None,
            disk_use: Default::default(),
            queue: None,
            disk: None,
            caches: vec!["cargo-registry".into(), "sccache".into()],
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, profile: Option<&str>) -> PassengerRequest {
    let mut wanted = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if let Some(profile) = profile {
        wanted["profile"] = profile.into();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Fleet {
    async fn handed_over(&self, who: &str, key: &str, profile: Option<&str>) -> Launch {
        let passenger = self
            .coordinator
            .submit(&principal(who), &request(key, profile))
            .unwrap()
            .ticket_id;
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
        self.backend
            .spec(&service_name("local", passenger, 1))
            .expect("the passenger was handed over")
    }
}

#[tokio::test]
async fn a_passenger_on_a_caching_profile_gets_its_principals_volumes() {
    let fleet = fleet(None);
    let spec = fleet.handed_over("alice", "a", Some("cached")).await;
    assert_eq!(spec.caches.len(), 3, "{:?}", spec.caches);
    let targets: Vec<&str> = spec.caches.iter().map(|m| m.target.as_str()).collect();
    assert!(targets.contains(&"/home/depot/.cargo/registry"));
    assert!(targets.contains(&"/home/depot/.sccache"));
    assert_eq!(spec.env["SCCACHE_DIR"], "/home/depot/.sccache");
    assert_eq!(spec.env["RUSTC_WRAPPER"], "sccache");
}

#[tokio::test]
async fn two_principals_on_the_same_profile_never_share_a_volume() {
    let fleet = fleet(None);
    let alice = fleet.handed_over("alice", "a", Some("cached")).await;
    let bob = fleet.handed_over("bob", "b", Some("cached")).await;
    for mount in &alice.caches {
        assert!(!bob
            .caches
            .iter()
            .any(|m: &CacheMount| m.volume == mount.volume));
    }
    assert_eq!(bob.caches.len(), 3);
}

#[tokio::test]
async fn a_passenger_without_a_caching_profile_mounts_nothing() {
    let fleet = fleet(None);
    let plain = fleet.handed_over("alice", "p", None).await;
    assert!(plain.caches.is_empty());
    assert!(!plain.env.contains_key("SCCACHE_DIR"));
    let starter = fleet.handed_over("alice", "s", Some("unit-test")).await;
    assert!(starter.caches.is_empty());
}

#[tokio::test]
async fn the_runner_hands_the_cache_environment_to_the_command() {
    let fleet = fleet(Some("http://127.0.0.1:1"));
    fleet.handed_over("alice", "r", Some("cached")).await;
    let id = fleet
        .coordinator
        .submit(&principal("alice"), &request("r", Some("cached")))
        .unwrap()
        .ticket_id;
    let status = fleet.coordinator.status(&principal("alice"), id).unwrap();
    let manifest = fleet.coordinator.runner_manifest(&status).unwrap();
    assert_eq!(manifest.env["SCCACHE_DIR"], "/home/depot/.sccache");
    assert_eq!(manifest.env["RUSTC_WRAPPER"], "sccache");
}

#[tokio::test]
async fn swarm_gets_each_cache_as_a_labelled_volume_mount() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    let spec = Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["cargo".into(), "test".into()],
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
        caches: vec![CacheMount {
            volume: "depot-cache-local-alice-sccache".into(),
            target: "/home/depot/.sccache".into(),
            options: None,
        }],
    };
    backend.launch(&spec).await.unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    let mounts = &sent["TaskTemplate"]["ContainerSpec"]["Mounts"];
    assert_eq!(mounts.as_array().map(Vec::len), Some(1), "{mounts}");
    assert_eq!(mounts[0]["Type"], "volume");
    assert_eq!(mounts[0]["Source"], "depot-cache-local-alice-sccache");
    assert_eq!(mounts[0]["Target"], "/home/depot/.sccache");
    assert_eq!(mounts[0]["ReadOnly"], false);
    assert_eq!(
        mounts[0]["VolumeOptions"]["Labels"]["depot.managed"],
        "true"
    );
    assert_eq!(mounts[0]["VolumeOptions"]["Labels"]["depot.fleet"], "local");
}
