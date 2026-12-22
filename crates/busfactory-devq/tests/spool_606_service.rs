use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::service_name;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{JobRequest, ResourceRequest};

const GIB: u64 = 1 << 30;

fn rig(change: impl FnOnce(&mut DevqConfig)) -> (tempfile::TempDir, Arc<FakeBackend>, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 * GIB },
    );
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.worker_url = Some("https://coordinator:8787".into());
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
        },
    );
    change(&mut config);
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    (dir, backend, coordinator)
}

fn request() -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

#[tokio::test]
async fn a_pool_with_a_spool_directory_gives_every_runner_that_directory() {
    let (_dir, backend, coordinator) = rig(|c| c.server.spool_dir = Some("/var/lib/devq-spool".into()));
    let who = Principal { name: "alice".into(), operator: false };
    let job = coordinator.submit(&who, &request()).unwrap().job_id;
    coordinator.reconcile().await.unwrap();
    let spec = backend.spec(&service_name("local", job, 1)).unwrap();
    assert_eq!(spec.binds, [("/var/lib/devq-spool".to_string(), "/spool".to_string())]);
    assert_eq!(spec.env["DEVQ_SPOOL_DIR"], "/spool");
}

#[tokio::test]
async fn without_one_nothing_is_mounted() {
    let (_dir, backend, coordinator) = rig(|_| {});
    let who = Principal { name: "alice".into(), operator: false };
    let job = coordinator.submit(&who, &request()).unwrap().job_id;
    coordinator.reconcile().await.unwrap();
    let spec = backend.spec(&service_name("local", job, 1)).unwrap();
    assert!(spec.binds.is_empty());
    assert!(!spec.env.contains_key("DEVQ_SPOOL_DIR"));
}
