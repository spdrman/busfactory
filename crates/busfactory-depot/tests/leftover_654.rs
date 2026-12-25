use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;
const REPO: &str = "registry.local/depot-rust";

#[derive(Default)]
struct Bus {
    leftovers: Mutex<Vec<Resource>>,
    stopped: Mutex<Vec<Resource>>,
    refusals: AtomicUsize,
    removed: Mutex<Vec<String>>,
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(self.stopped.lock().unwrap().clone())
    }

    async fn remove_container(&self, id: &str) -> Result<(), String> {
        if self.refusals.load(Ordering::SeqCst) > 0 {
            self.refusals.fetch_sub(1, Ordering::SeqCst);
            return Err("container is running".into());
        }
        self.removed.lock().unwrap().push(id.to_owned());
        self.leftovers.lock().unwrap().retain(|r| r.id != id);
        self.stopped.lock().unwrap().retain(|r| r.id != id);
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(self.leftovers.lock().unwrap().clone())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    bus: Arc<Bus>,
    config: DepotConfig,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn resource(id: &str, service: &str, bytes: u64) -> Resource {
    Resource {
        id: id.into(),
        name: id.into(),
        bytes,
        volume: false,
        service: Some(service.into()),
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
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("{REPO}@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    let bus = Arc::new(Bus::default());
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("w1".into(), bus.clone());
    coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 5,
            fleet_repos: vec![REPO.into()],
        },
    });
    Rig {
        _dir: dir,
        clock,
        backend,
        coordinator,
        bus,
        config,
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

    async fn submit_and_start(&self) -> TicketId {
        let passenger = self
            .coordinator
            .submit(&alice(), &request())
            .unwrap()
            .ticket_id;
        self.tick().await;
        passenger
    }

    async fn finish(&self, passenger: TicketId) {
        self.backend.finish(&service_name("local", passenger, 1), 0);
        self.tick().await;
        assert_eq!(
            self.coordinator.status(&alice(), passenger).unwrap().state,
            PassengerState::Succeeded
        );
    }

    fn note(&self, passenger: TicketId) -> Option<String> {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .leftover_note
    }
}

#[tokio::test]
async fn a_cleanup_that_did_not_finish_is_retried_on_the_next_pass_until_the_container_is_gone() {
    let rig = rig();
    let passenger = rig.submit_and_start().await;
    let service = service_name("local", passenger, 1);
    *rig.bus.leftovers.lock().unwrap() = vec![resource("c1", &service, 4096)];
    rig.bus.refusals.store(1, Ordering::SeqCst);
    rig.finish(passenger).await;
    assert_eq!(rig.bus.leftovers.lock().unwrap().len(), 1);
    rig.clock.advance(6 * 60_000);
    rig.coordinator.cleanup_pass().await;
    assert!(rig.bus.leftovers.lock().unwrap().is_empty());
    assert_eq!(rig.bus.removed.lock().unwrap().as_slice(), ["c1"]);
}

#[tokio::test]
async fn the_passenger_record_says_which_bus_still_holds_a_container_until_it_is_removed() {
    let rig = rig();
    let passenger = rig.submit_and_start().await;
    let service = service_name("local", passenger, 1);
    *rig.bus.leftovers.lock().unwrap() = vec![resource("c1", &service, 4096)];
    rig.bus.refusals.store(1, Ordering::SeqCst);
    rig.finish(passenger).await;
    let note = rig
        .note(passenger)
        .expect("a note about the container that is still there");
    assert!(note.contains("w1"), "{note}");
    rig.clock.advance(6 * 60_000);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(rig.note(passenger), None);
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
async fn a_restart_keeps_retrying_the_cleanup_and_clears_the_note() {
    let rig = rig();
    let passenger = rig.submit_and_start().await;
    let service = service_name("local", passenger, 1);
    *rig.bus.leftovers.lock().unwrap() = vec![resource("c1", &service, 4096)];
    rig.bus.refusals.store(1, Ordering::SeqCst);
    rig.finish(passenger).await;
    let Rig {
        _dir,
        clock,
        backend,
        coordinator,
        bus,
        config,
    } = rig;
    drop(coordinator);
    let restarted = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("w1".into(), bus.clone());
    restarted.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 5,
            fleet_repos: vec![REPO.into()],
        },
    });
    clock.advance(6 * 60_000);
    restarted.cleanup_pass().await;
    assert!(bus.leftovers.lock().unwrap().is_empty());
    assert_eq!(
        restarted
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .leftover_note,
        None
    );
}

#[tokio::test]
async fn a_pass_removes_exited_containers_of_services_that_are_gone_with_no_disk_shortfall() {
    let rig = rig();
    *rig.bus.stopped.lock().unwrap() = vec![resource("old", "depot-local-gone-a1", 7 * GIB)];
    rig.tick().await;
    rig.coordinator.cleanup_pass().await;
    assert_eq!(rig.bus.removed.lock().unwrap().as_slice(), ["old"]);
}

#[tokio::test]
async fn a_pass_leaves_the_exited_container_of_a_service_that_is_still_live() {
    let rig = rig();
    let passenger = rig.submit_and_start().await;
    let service = service_name("local", passenger, 1);
    *rig.bus.stopped.lock().unwrap() = vec![
        resource("mine", &service, GIB),
        resource("old", "depot-local-gone-a1", GIB),
    ];
    rig.clock.advance(6 * 60_000);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(rig.bus.removed.lock().unwrap().as_slice(), ["old"]);
}
