use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::{service_name, ServiceSpec};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image, Node};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{GpuProbe, JobId, JobRequest, JobState, ResourceRequest, WorkerInfo};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    clock: Arc<FakeClock>,
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[(&str, u32, u32)]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DevqConfig::default();
    for (id, declared, advertised) in workers {
        backend.add_worker(id, size(8, 16));
        backend.set_gpus(id, *advertised);
        config.nodes.insert(
            (*id).into(),
            Node {
                gpus: *declared,
                ..Node::default()
            },
        );
    }
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Pool {
        clock,
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, gpus: u32) -> JobRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if gpus > 0 {
        wanted["gpus"] = gpus.into();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Pool {
    fn submit(&self, key: &str, gpus: u32) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, gpus))
            .unwrap()
            .job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    fn reason(&self, job: JobId) -> String {
        self.coordinator
            .status(&alice(), job)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn handed_over(&self, job: JobId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", job, 1))
    }

    async fn worker(&self, id: &str) -> WorkerInfo {
        let reply = self.coordinator.workers().await;
        reply.workers.into_iter().find(|w| w.id == id).unwrap()
    }
}

#[tokio::test]
async fn a_gpu_job_goes_to_the_worker_that_has_a_card_and_asks_swarm_for_it() {
    let pool = pool(&[("plain", 0, 0), ("mars", 1, 1)]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    let spec = pool.handed_over(job).unwrap();
    assert_eq!(spec.gpus, 1);
    assert!(spec.constraints.iter().any(|c| c == "node.id==mars"));
}

#[tokio::test]
async fn a_job_without_gpus_reserves_none_and_asks_for_none() {
    let pool = pool(&[("mars", 1, 1)]);
    let job = pool.submit("a", 0);
    pool.tick().await;
    assert_eq!(pool.handed_over(job).unwrap().gpus, 0);
    assert_eq!(pool.worker("mars").await.gpus.reserved, 0);
}

#[tokio::test]
async fn cards_run_out_like_cpu_and_memory() {
    let pool = pool(&[("mars", 2, 2)]);
    let first = pool.submit("first", 1);
    let second = pool.submit("second", 1);
    let third = pool.submit("third", 1);
    pool.tick().await;
    assert_eq!(pool.state(first), JobState::Running);
    assert_eq!(pool.state(second), JobState::Running);
    assert_eq!(pool.state(third), JobState::Queued);
    assert!(pool.handed_over(third).is_none());
    let reason = pool.reason(third);
    assert!(reason.contains("mars has 0 of 2 GPUs free"), "{reason}");

    pool.backend.finish(&service_name("local", first, 1), 0);
    pool.tick().await;
    assert_eq!(pool.state(third), JobState::Running);
}

#[tokio::test]
async fn the_worker_snapshot_counts_cards_in_use() {
    let pool = pool(&[("mars", 2, 2)]);
    pool.submit("a", 1);
    pool.tick().await;
    let worker = pool.worker("mars").await;
    assert_eq!((worker.gpus.total, worker.gpus.reserved), (2, 1));
    assert_eq!(worker.gpus.problem, None);
}

#[tokio::test]
async fn a_job_that_wants_more_cards_than_any_worker_has_is_unschedulable() {
    let pool = pool(&[("plain", 0, 0), ("mars", 1, 1)]);
    let job = pool.submit("a", 2);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    let reason = pool.reason(job);
    assert!(reason.contains("2 GPUs"), "{reason}");
    assert!(pool.handed_over(job).is_none());
}

#[tokio::test]
async fn a_pool_with_no_cards_cannot_run_a_gpu_job() {
    let pool = pool(&[("plain", 0, 0)]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
}

#[tokio::test]
async fn a_worker_whose_cards_vanished_is_not_eligible_for_gpu_jobs() {
    let pool = pool(&[("mars", 1, 0)]);
    let worker = pool.worker("mars").await;
    assert_eq!(worker.gpus.total, 0);
    let problem = worker.gpus.problem.unwrap();
    assert!(problem.contains("declared 1"), "{problem}");
    assert!(problem.contains("advertises 0"), "{problem}");

    let gpu_job = pool.submit("gpu", 1);
    let cpu_job = pool.submit("cpu", 0);
    pool.tick().await;
    assert_eq!(pool.state(gpu_job), JobState::Unschedulable);
    assert!(pool.reason(gpu_job).contains("declared 1"));
    assert_eq!(pool.state(cpu_job), JobState::Running);
}

#[tokio::test]
async fn a_card_swarm_advertises_is_used_even_when_the_config_does_not_declare_it() {
    let pool = pool(&[("mars", 0, 1)]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}

#[tokio::test]
async fn status_says_which_gpu_the_job_got() {
    let pool = pool(&[("mars", 1, 1)]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    pool.backend
        .assign_gpus(&service_name("local", job, 1), &["GPU-4f2a"]);
    pool.tick().await;
    assert!(
        pool.reason(job).contains("GPU-4f2a"),
        "{}",
        pool.reason(job)
    );
}

fn failing(why: &str) -> GpuProbe {
    GpuProbe {
        cards: Vec::new(),
        error: Some(why.into()),
    }
}

fn healthy(cards: &[&str]) -> GpuProbe {
    GpuProbe {
        cards: cards.iter().map(|c| (*c).into()).collect(),
        error: None,
    }
}

#[tokio::test]
async fn a_failed_probe_stops_gpu_jobs_going_to_the_node_and_says_why() {
    let pool = pool(&[("mars", 1, 1)]);
    let why = "the card query failed: Driver/library version mismatch";
    pool.coordinator.report_gpu("mars", failing(why));
    let gpu_job = pool.submit("gpu", 1);
    let cpu_job = pool.submit("cpu", 0);
    pool.tick().await;
    assert_eq!(pool.state(gpu_job), JobState::Queued);
    assert!(pool.handed_over(gpu_job).is_none());
    let reason = pool.reason(gpu_job);
    assert!(
        reason.contains(&format!("mars gpu probe failed: {why}")),
        "{reason}"
    );
    assert_eq!(pool.state(cpu_job), JobState::Running);
    assert_eq!(
        pool.worker("mars").await.gpus.unhealthy.as_deref(),
        Some(why)
    );
}

#[tokio::test]
async fn the_next_passing_probe_lets_the_waiting_job_go() {
    let pool = pool(&[("mars", 1, 1)]);
    pool.coordinator.report_gpu("mars", failing("driver gone"));
    let job = pool.submit("gpu", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    pool.coordinator.report_gpu("mars", healthy(&["GPU-4f2a"]));
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
    assert_eq!(pool.worker("mars").await.gpus.unhealthy, None);
}

#[tokio::test]
async fn a_failure_that_nobody_has_repeated_for_minutes_is_not_held_against_the_node() {
    let pool = pool(&[("mars", 1, 1)]);
    pool.coordinator.report_gpu("mars", failing("driver gone"));
    pool.clock.advance(181_000);
    let job = pool.submit("gpu", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}

#[tokio::test]
async fn a_probe_that_sees_fewer_cards_than_the_node_has_counts_as_failed() {
    let pool = pool(&[("mars", 2, 2)]);
    pool.coordinator.report_gpu("mars", healthy(&["GPU-4f2a"]));
    let job = pool.submit("gpu", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    let unhealthy = pool.worker("mars").await.gpus.unhealthy.unwrap();
    assert!(unhealthy.contains("1 of 2"), "{unhealthy}");
}

#[tokio::test]
async fn a_node_nobody_probed_is_still_trusted() {
    let pool = pool(&[("mars", 1, 1)]);
    let job = pool.submit("gpu", 1);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}
