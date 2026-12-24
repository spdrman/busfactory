use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::Pull;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{Arch, JobRequest, JobState, Platform, ResourceRequest};

const GIB: u64 = 1 << 30;

fn reference(name: &str) -> String {
    format!("registry.local/{name}@sha256:{}", "a".repeat(64))
}

struct Pool {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[&str], images: &[(&str, Arch)]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in workers {
        backend.add_worker(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    for (name, arch) in images {
        config.images.insert(
            (*name).into(),
            Image {
                reference: reference(name),
                platform: Platform { arch: *arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        _dir: dir,
        backend,
        coordinator,
    }
}

impl Pool {
    async fn ticks(&self, n: usize) {
        for _ in 0..n {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn pulled(&self, image: &str, worker: &str) -> Option<Pull> {
        self.backend
            .pulls()
            .into_iter()
            .find(|((i, w), _)| *i == reference(image) && w == worker)
            .map(|(_, p)| p)
    }
}

#[tokio::test]
async fn every_approved_image_ends_up_on_every_ready_node() {
    let pool = pool(
        &["w1", "w2"],
        &[("rust", Arch::Amd64), ("node", Arch::Amd64)],
    );
    pool.ticks(6).await;
    for image in ["rust", "node"] {
        for worker in ["w1", "w2"] {
            assert_eq!(
                pool.pulled(image, worker),
                Some(Pull::Pulled),
                "{image} on {worker}"
            );
        }
    }
}

#[tokio::test]
async fn a_node_pulls_one_image_at_a_time() {
    let pool = pool(&["w1"], &[("rust", Arch::Amd64), ("node", Arch::Amd64)]);
    pool.ticks(1).await;
    assert_eq!(pool.backend.pulls().len(), 1, "{:?}", pool.backend.pulls());
    pool.ticks(1).await;
    assert_eq!(pool.backend.pulls().len(), 2, "{:?}", pool.backend.pulls());
}

#[tokio::test]
async fn an_image_for_another_architecture_is_not_pulled() {
    let pool = pool(&["w1"], &[("rust", Arch::Amd64), ("arm", Arch::Arm64)]);
    pool.ticks(6).await;
    assert_eq!(pool.pulled("rust", "w1"), Some(Pull::Pulled));
    assert_eq!(pool.pulled("arm", "w1"), None);
}

#[tokio::test]
async fn a_failed_pull_is_not_retried_and_does_not_stop_jobs() {
    let pool = pool(&["w1"], &[("rust", Arch::Amd64)]);
    pool.backend.fail_pulls();
    pool.ticks(8).await;
    assert!(matches!(pool.pulled("rust", "w1"), Some(Pull::Failed(_))));
    assert_eq!(pool.backend.pull_calls(), 2);
    let request: JobRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 3600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let alice = Principal {
        name: "alice".into(),
        operator: false,
    };
    let job = pool.coordinator.submit(&alice, &request).unwrap().job_id;
    pool.ticks(2).await;
    assert_eq!(
        pool.coordinator.status(&alice, job).unwrap().state,
        JobState::Running
    );
}
