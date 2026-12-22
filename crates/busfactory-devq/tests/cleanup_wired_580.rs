use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_devq::auth::Principal;
use busfactory_devq::cleanup::{ImageInfo, Janitor, NodeDocker, Policy, Resource, Space};
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::{service_name, Backend, BackendError, ServiceObservation, ServiceSpec};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::report::LogChunk;
use busfactory_devq_core::{JobId, JobRequest, JobState, ResourceRequest, WorkerInfo};

const GIB: u64 = 1 << 30;

struct Spy {
    inner: Arc<FakeBackend>,
    paused: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl Backend for Spy {
    async fn health(&self) -> Result<String, BackendError> {
        self.inner.health().await
    }

    async fn workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        self.inner.workers().await
    }

    async fn create(&self, spec: &ServiceSpec) -> Result<(), BackendError> {
        self.inner.create(spec).await
    }

    async fn inspect(&self, name: &str) -> Result<Option<ServiceObservation>, BackendError> {
        self.inner.inspect(name).await
    }

    async fn list_owned(&self) -> Result<Vec<ServiceObservation>, BackendError> {
        self.inner.list_owned().await
    }

    async fn logs(&self, name: &str, max_bytes: u32) -> Result<Vec<LogChunk>, BackendError> {
        self.inner.logs(name, max_bytes).await
    }

    async fn remove(&self, name: &str) -> Result<(), BackendError> {
        self.inner.remove(name).await
    }

    async fn snapshot(&self) -> Result<busfactory_devq_core::backend::Snapshot, BackendError> {
        self.inner.snapshot().await
    }

    async fn set_node_paused(&self, hostname: &str, paused: bool) -> Result<(), BackendError> {
        self.paused.lock().unwrap().push((hostname.to_owned(), paused));
        Ok(())
    }
}

#[derive(Default)]
struct Disk {
    free: Mutex<u64>,
    leftovers: Mutex<Vec<Resource>>,
    asked: Mutex<Vec<String>>,
    reclaimable_cache: Mutex<u64>,
}

#[async_trait]
impl NodeDocker for Disk {
    async fn space(&self) -> Result<Space, String> {
        Ok(Space { free: *self.free.lock().unwrap(), total: 100 })
    }

    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<u64, String> {
        Ok(0)
    }

    async fn prune_build_cache(&self, _older_than_hours: u32) -> Result<u64, String> {
        let freed = std::mem::take(&mut *self.reclaimable_cache.lock().unwrap());
        *self.free.lock().unwrap() += freed;
        Ok(freed)
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn unused_volumes(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, _id: &str) -> Result<u64, String> {
        Ok(self.leftovers.lock().unwrap().pop().map_or(0, |r| r.bytes))
    }

    async fn remove_volume(&self, _id: &str) -> Result<u64, String> {
        Ok(0)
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
    spy: Arc<Spy>,
    coordinator: Arc<Coordinator>,
    disk: Arc<Disk>,
}

fn alice() -> Principal {
    Principal { name: "alice".into(), operator: false }
}

fn rig(free: u64) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker("w1", ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 * GIB });
    let spy = Arc::new(Spy { inner: backend.clone(), paused: Mutex::default() });
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image { reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)), platform: Default::default(), toolchains: Vec::new() },
    );
    let coordinator = Coordinator::open(config, None, spy.clone(), clock.clone()).unwrap();
    let disk = Arc::new(Disk { free: Mutex::new(free), ..Disk::default() });
    let mut nodes: BTreeMap<String, Arc<dyn NodeDocker>> = BTreeMap::new();
    nodes.insert("w1".into(), disk.clone());
    coordinator.set_janitor(Janitor {
        nodes,
        policy: Policy { approved: Vec::new(), keep_last: 1, protected: Vec::new(), free_floor_percent: 20, cache_max_age_hours: 72 },
    });
    Rig { _dir: dir, clock, backend, spy, coordinator, disk }
}

fn request() -> JobRequest {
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

    async fn run_one_job(&self) -> JobId {
        let job = self.coordinator.submit(&alice(), &request()).unwrap().job_id;
        self.tick().await;
        self.backend.finish(&service_name("local", job, 1), 0);
        self.tick().await;
        assert_eq!(self.coordinator.status(&alice(), job).unwrap().state, JobState::Succeeded);
        job
    }
}

#[tokio::test]
async fn after_a_task_the_node_is_asked_what_it_left_and_the_bytes_freed_are_in_the_job_record() {
    let rig = rig(90);
    *rig.disk.leftovers.lock().unwrap() = vec![Resource { id: "c1".into(), name: "c1".into(), bytes: 4096, created_by_pool: true, created: 0, volume: false }];
    let job = rig.run_one_job().await;
    let service = service_name("local", job, 1);
    assert!(rig.disk.asked.lock().unwrap().contains(&service));
    let status = rig.coordinator.status(&alice(), job).unwrap();
    assert_eq!(status.attempt.freed_bytes, Some(4096));
}

#[tokio::test]
async fn a_node_with_nothing_left_records_zero_freed() {
    let rig = rig(90);
    let job = rig.run_one_job().await;
    assert_eq!(rig.coordinator.status(&alice(), job).unwrap().attempt.freed_bytes, Some(0));
}

#[tokio::test]
async fn a_node_the_janitor_cannot_reach_does_not_stop_the_job_from_finishing() {
    let rig = rig(90);
    let mut nodes: BTreeMap<String, Arc<dyn NodeDocker>> = BTreeMap::new();
    nodes.insert("other".into(), rig.disk.clone());
    rig.coordinator.set_janitor(Janitor {
        nodes,
        policy: Policy { approved: Vec::new(), keep_last: 1, protected: Vec::new(), free_floor_percent: 20, cache_max_age_hours: 72 },
    });
    let job = rig.run_one_job().await;
    assert_eq!(rig.coordinator.status(&alice(), job).unwrap().attempt.freed_bytes, None);
}

#[tokio::test]
async fn a_node_that_stays_below_the_floor_is_paused_and_one_that_recovers_is_resumed() {
    let rig = rig(5);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(*rig.spy.paused.lock().unwrap(), [("w1".to_owned(), true)]);

    *rig.disk.free.lock().unwrap() = 60;
    rig.clock.advance(10 * 60_000);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(*rig.spy.paused.lock().unwrap(), [("w1".to_owned(), true), ("w1".to_owned(), false)]);
}

#[tokio::test]
async fn a_sweep_that_makes_room_does_not_pause_the_node() {
    let rig = rig(10);
    *rig.disk.reclaimable_cache.lock().unwrap() = 30;
    rig.coordinator.cleanup_pass().await;
    assert!(rig.spy.paused.lock().unwrap().is_empty());
    assert_eq!(*rig.disk.free.lock().unwrap(), 40);
}

#[tokio::test]
async fn passes_closer_together_than_the_interval_do_nothing() {
    let rig = rig(5);
    rig.coordinator.cleanup_pass().await;
    *rig.disk.free.lock().unwrap() = 60;
    rig.clock.advance(1_000);
    rig.coordinator.cleanup_pass().await;
    assert_eq!(rig.spy.paused.lock().unwrap().len(), 1);
}
