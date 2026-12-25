use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    Availability, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;
const REPO: &str = "registry.local/depot-rust";

#[derive(Default)]
struct Disk {
    images: Mutex<Vec<ImageInfo>>,
    leftovers: Mutex<Vec<Resource>>,
    asked: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
}

#[async_trait]
impl BusDocker for Disk {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(self.images.lock().unwrap().clone())
    }

    async fn remove_image(&self, id: &str) -> Result<(), String> {
        self.removed.lock().unwrap().push(id.to_owned());
        let mut images = self.images.lock().unwrap();
        let at = images
            .iter()
            .position(|i| i.id == id)
            .ok_or("no such image")?;
        images.remove(at);
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, _id: &str) -> Result<(), String> {
        self.leftovers.lock().unwrap().pop();
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String> {
        self.asked.lock().unwrap().push(service.to_owned());
        Ok(self.leftovers.lock().unwrap().clone())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    disk: Arc<Disk>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn old_image(digest: &str, size: u64) -> ImageInfo {
    ImageInfo {
        id: format!("id-{digest}"),
        tags: vec![format!("{REPO}:old")],
        digests: vec![format!("{REPO}@sha256:{digest}")],
        size,
        created: 1,
        last_used: Some(1),
        in_use: false,
    }
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.disk_floor_percent = 20;
    config.limits.disk_floor_bytes = Some("1B".into());
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("{REPO}@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    let disk = Arc::new(Disk::default());
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("w1".into(), disk.clone());
    coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: vec!["a".repeat(64)],
            keep_last: 5,
            fleet_repos: vec![REPO.into()],
        },
    });
    Rig {
        _dir: dir,
        clock,
        backend,
        coordinator,
        disk,
    }
}

fn request() -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"], "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600, "idempotency_key": "k1",
    }))
    .unwrap()
}

impl Rig {
    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn run_one_passenger(&self) -> TicketId {
        let passenger = self
            .coordinator
            .submit(&alice(), &request())
            .unwrap()
            .ticket_id;
        self.tick().await;
        self.backend.finish(&service_name("local", passenger, 1), 0);
        self.tick().await;
        assert_eq!(
            self.coordinator.status(&alice(), passenger).unwrap().state,
            PassengerState::Succeeded
        );
        passenger
    }
}

#[tokio::test]
async fn after_a_task_the_bus_is_asked_what_it_left_and_the_bytes_freed_are_in_the_passenger_record(
) {
    let rig = rig();
    *rig.disk.leftovers.lock().unwrap() = vec![Resource {
        id: "c1".into(),
        name: "c1".into(),
        bytes: 4096,
        volume: false,
        service: None,
    }];
    let passenger = rig.run_one_passenger().await;
    assert!(rig
        .disk
        .asked
        .lock()
        .unwrap()
        .contains(&service_name("local", passenger, 1)));
    assert_eq!(
        rig.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .freed_bytes,
        Some(4096)
    );
}

#[tokio::test]
async fn a_bus_with_nothing_left_records_zero_freed() {
    let rig = rig();
    let passenger = rig.run_one_passenger().await;
    assert_eq!(
        rig.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .freed_bytes,
        Some(0)
    );
}

#[tokio::test]
async fn a_bus_the_janitor_cannot_reach_does_not_stop_the_passenger_from_finishing() {
    let rig = rig();
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("other".into(), rig.disk.clone());
    rig.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: vec![REPO.into()],
        },
    });
    let passenger = rig.run_one_passenger().await;
    assert_eq!(
        rig.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .freed_bytes,
        None
    );
}

#[tokio::test]
async fn a_bus_below_the_floor_that_k13_already_reports_draining_is_swept_with_the_same_numbers() {
    let rig = rig();
    *rig.disk.images.lock().unwrap() = vec![old_image("bbb", 30 * GIB), old_image("ccc", 30 * GIB)];
    rig.backend.set_disk("w1", 10 * GIB, 100 * GIB);
    rig.tick().await;
    let bus = rig.coordinator.buses().await.buses.remove(0);
    assert_eq!(bus.availability, Availability::Draining);
    assert!(bus
        .availability_reason
        .unwrap()
        .contains("below the free-space floor"));
    rig.coordinator.cleanup_pass().await;
    assert_eq!(
        rig.disk.removed.lock().unwrap().len(),
        1,
        "10 GiB short of 20 GiB, one 30 GiB image is enough"
    );
}

#[tokio::test]
async fn a_bus_above_the_floor_is_not_swept() {
    let rig = rig();
    *rig.disk.images.lock().unwrap() = vec![old_image("bbb", GIB), old_image("ccc", GIB)];
    rig.backend.set_disk("w1", 60 * GIB, 100 * GIB);
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    assert!(rig.disk.removed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_coordinator_never_changes_a_buses_availability_itself() {
    let rig = rig();
    *rig.disk.images.lock().unwrap() = Vec::new();
    rig.backend.set_disk("w1", GIB, 100 * GIB);
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    rig.backend.set_disk("w1", 60 * GIB, 100 * GIB);
    rig.clock.advance(10 * 60_000);
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    let bus = rig.coordinator.buses().await.buses.remove(0);
    assert_eq!(bus.availability, Availability::Ready);
}

#[tokio::test]
async fn passes_closer_together_than_the_interval_do_nothing() {
    let rig = rig();
    *rig.disk.images.lock().unwrap() = vec![old_image("bbb", 30 * GIB), old_image("ccc", 30 * GIB)];
    rig.backend.set_disk("w1", 10 * GIB, 100 * GIB);
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    rig.clock.advance(1_000);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(rig.disk.removed.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_bus_that_never_answers_does_not_hold_up_the_pass() {
    struct Stuck;
    #[async_trait]
    impl BusDocker for Stuck {
        async fn images(&self) -> Result<Vec<ImageInfo>, String> {
            std::future::pending().await
        }
        async fn remove_image(&self, _id: &str) -> Result<(), String> {
            Ok(())
        }
        async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
            std::future::pending().await
        }
        async fn remove_container(&self, _id: &str) -> Result<(), String> {
            Ok(())
        }
        async fn remove_volume(&self, _id: &str) -> Result<(), String> {
            Ok(())
        }
        async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
            std::future::pending().await
        }
    }
    let rig = rig();
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("w1".into(), Arc::new(Stuck));
    rig.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: vec![REPO.into()],
        },
    });
    let one_hour = std::time::Duration::from_secs(3600);
    tokio::time::timeout(one_hour, rig.coordinator.cleanup_pass())
        .await
        .expect("the pass waited on a bus for an hour");
    tokio::time::timeout(one_hour, rig.run_one_passenger())
        .await
        .expect("a finished passenger waited on a bus for an hour");
}

#[tokio::test]
async fn the_buses_list_shows_the_last_sweep_of_each_bus() {
    let rig = rig();
    *rig.disk.images.lock().unwrap() = vec![old_image("bbb", 30 * GIB), old_image("ccc", 30 * GIB)];
    rig.backend.set_disk("w1", 10 * GIB, 100 * GIB);
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    let sweeps = rig.coordinator.buses().await.sweeps;
    assert_eq!(sweeps.len(), 1, "{sweeps:?}");
    assert_eq!(
        (
            sweeps[0].bus.as_str(),
            sweeps[0].removed,
            sweeps[0].freed_bytes
        ),
        ("w1", 1, 30 * GIB)
    );
    assert_eq!(sweeps[0].shortfall_bytes, 10 * GIB);
}
