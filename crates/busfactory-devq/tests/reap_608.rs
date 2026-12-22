#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::swarm::SwarmBackend;
use busfactory_devq_core::backend::{service_name, Backend, BackendErrorKind, TaskState};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{JobId, JobRequest, JobState, ResourceRequest};
use docker_api::{node, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    _dir: tempfile::TempDir,
}

fn pool() -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        backend,
        coordinator,
        _dir: dir,
    }
}

impl Pool {
    async fn running_job_with_a_stuck_stop(&self) -> JobId {
        let request: JobRequest = serde_json::from_value(json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let job = self.coordinator.submit(&alice(), &request).unwrap().job_id;
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
        self.backend.stick_removal(&service_name("local", job, 1));
        self.backend
            .set_task(&service_name("local", job, 1), TaskState::Running, None);
        job
    }
}

#[tokio::test]
async fn a_forced_cancel_has_the_leftover_container_removed_on_its_node() {
    let pool = pool();
    let job = pool.running_job_with_a_stuck_stop().await;
    pool.backend
        .set_leftover(&service_name("local", job, 1), "w1", "c0ffee");
    pool.backend
        .set_leftover("devq-local-someone-else-a1", "w1", "other");
    let reply = pool.coordinator.cancel_force(&alice(), job).await.unwrap();
    assert_eq!(reply.state, JobState::OutcomeUnknown);
    assert_eq!(
        pool.backend.containers_removed(),
        [("w1".to_string(), "c0ffee".to_string())]
    );
}

#[tokio::test]
async fn a_node_that_refuses_does_not_stop_the_forced_cancel_from_settling() {
    let pool = pool();
    let job = pool.running_job_with_a_stuck_stop().await;
    pool.backend
        .set_leftover(&service_name("local", job, 1), "w1", "c0ffee");
    pool.backend.refuse_container_removal();
    let reply = pool.coordinator.cancel_force(&alice(), job).await.unwrap();
    assert_eq!(reply.state, JobState::OutcomeUnknown);
    assert!(pool.backend.containers_removed().is_empty());
}

fn engine(containers: Vec<serde_json::Value>) -> Api {
    Api {
        containers,
        ..Api::default()
    }
}

fn container(id: &str, pool: &str) -> serde_json::Value {
    json!({"Id": id, "Config": {"Labels": {"devq.managed": "true", "devq.pool": pool}}})
}

async fn rig(containers: Vec<serde_json::Value>) -> (SwarmBackend, Shared) {
    let manager: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        ..Api::default()
    }));
    let node_engine: Shared = Arc::new(Mutex::new(engine(containers)));
    let manager_at = docker_api::serve(manager).await;
    let engine_at = docker_api::serve(node_engine.clone()).await;
    let backend = SwarmBackend::new(Some(manager_at), "local", "devq.enabled=true")
        .with_node_engines([("n1".to_string(), engine_at)]);
    (backend, node_engine)
}

#[tokio::test]
async fn a_container_of_this_pool_is_removed_through_its_nodes_engine_with_force() {
    let (backend, engine) = rig(vec![container("abc", "local")]).await;
    backend.remove_container("n1", "abc").await.unwrap();
    let removed = engine.lock().unwrap().removed_containers.clone();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(
        removed[0].starts_with("abc?") && removed[0].contains("force=true"),
        "{removed:?}"
    );
}

#[tokio::test]
async fn a_container_that_is_not_this_pools_is_left_alone() {
    let (backend, engine) = rig(vec![container("foreign", "somebody-else")]).await;
    let refused = backend.remove_container("n1", "foreign").await.unwrap_err();
    assert_eq!(refused.kind, BackendErrorKind::NotOwned, "{refused}");
    assert!(engine.lock().unwrap().removed_containers.is_empty());
}

#[tokio::test]
async fn a_node_without_an_engine_address_is_refused() {
    let (backend, engine) = rig(vec![container("abc", "local")]).await;
    let refused = backend.remove_container("n2", "abc").await.unwrap_err();
    assert_eq!(refused.kind, BackendErrorKind::Rejected, "{refused}");
    assert!(engine.lock().unwrap().removed_containers.is_empty());
}
