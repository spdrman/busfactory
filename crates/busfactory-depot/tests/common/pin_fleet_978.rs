#![allow(dead_code)]

use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::{Arch, Availability, BusInfo, Platform};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerState, PassengerStatus, ResourceRequest, TicketId, TripId};

pub const GIB: u64 = 1 << 30;

pub struct Fleet {
    pub _dir: tempfile::TempDir,
    pub clock: Arc<FakeClock>,
    pub backend: Arc<FakeDriver>,
    pub coordinator: Arc<Coordinator>,
    pub config: DepotConfig,
}

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

pub fn operator() -> Principal {
    Principal {
        name: "local".into(),
        operator: true,
    }
}

pub async fn fleet(buses: &[(&str, Arch, u64)], extra_toml: &str) -> Fleet {
    let sized: Vec<(&str, Arch, u64, u64)> =
        buses.iter().map(|(i, a, c)| (*i, *a, *c, 128)).collect();
    fleet_sized(&sized, extra_toml).await
}

pub async fn fleet_sized(buses: &[(&str, Arch, u64, u64)], extra_toml: &str) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, arch, cpus, gib) in buses {
        backend.add_bus_info(BusInfo {
            id: (*id).into(),
            hostname: (*id).into(),
            platform: Platform { arch: *arch },
            eligible: true,
            availability: Availability::Ready,
            total: size(*cpus, *gib),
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
        });
    }
    let text = format!(
        "[limits]\nmax_cpu = \"64\"\nqueue_timeout_seconds = 10800\n[profiles.docs]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 600\ndisk_use = \"light\"\n{extra_toml}"
    );
    let mut config = DepotConfig::parse(&text).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.fleet.max_outstanding_services = 200;
    config.fleet.max_accepted_passengers = 100_000;
    config.fleet.max_passengers_per_project = 100_000;
    if !extra_toml.contains("pins =") {
        config.fleet.pins = true;
    }
    if !extra_toml.contains("pin_after_seconds") {
        config.fleet.pin_after_seconds = Some(0);
    }
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        backend,
        coordinator,
        config,
    }
}

pub fn request(key: &str, arch: Arch, cpus: u64, timeout_seconds: u64) -> serde_json::Value {
    let image = if arch == Arch::Arm64 {
        "rust-arm64"
    } else {
        "rust"
    };
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": image,
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": timeout_seconds,
        "idempotency_key": key,
    });
    if arch == Arch::Arm64 {
        wanted["platform"] = serde_json::json!({"arch": "arm64"});
    }
    wanted
}

impl Fleet {
    pub fn restart(self) -> Fleet {
        let Fleet {
            _dir,
            clock,
            backend,
            coordinator,
            config,
        } = self;
        drop(coordinator);
        let coordinator =
            Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
        Fleet {
            _dir,
            clock,
            backend,
            coordinator,
            config,
        }
    }

    pub fn audited(&self, kind: &str) -> Vec<serde_json::Value> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| entry.detail)
            .collect()
    }

    pub fn pinned(&self, passenger: TicketId) -> Vec<serde_json::Value> {
        self.audited("pin_set")
            .into_iter()
            .filter(|d| d["passenger"] == passenger.to_string())
            .collect()
    }

    pub fn send(&self, wanted: serde_json::Value) -> TicketId {
        let wanted = serde_json::from_value(wanted).unwrap();
        self.coordinator
            .submit(&operator(), &wanted)
            .unwrap()
            .ticket_id
    }

    pub fn status(&self, passenger: TicketId) -> PassengerStatus {
        self.coordinator.status(&operator(), passenger).unwrap()
    }

    pub fn state(&self, passenger: TicketId) -> PassengerState {
        self.status(passenger).state
    }

    pub async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    pub fn advance_seconds(&self, seconds: u64) {
        self.clock.advance(seconds * 1000);
    }

    pub async fn finish(&self, passenger: TicketId) {
        self.backend.finish(&service_name("local", passenger, 1), 0);
        self.tick().await;
    }

    pub async fn foreign(&self, cpus: u64) {
        let other = Launch {
            fleet: "other".into(),
            ticket_id: TicketId::new(),
            trip_id: TripId::new(),
            trip_number: 1,
            image: format!("registry.local/other@sha256:{}", "b".repeat(64)),
            command: vec!["sleep".into(), "infinity".into()],
            env: Default::default(),
            resources: size(cpus, 2),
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
            reserve_memory_bytes: None,
        };
        self.backend.launch(&other).await.unwrap();
    }
}
