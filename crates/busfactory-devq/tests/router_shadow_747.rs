use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::service_name;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image, JobSpec};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{
    Arch, Availability, JobId, JobRequest, JobState, Platform, ResourceRequest, WorkerInfo,
};
use serde_json::Value;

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

fn worker(id: &str, arch: Arch, total: ResourceRequest) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total,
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
        host: None,
        availability_reason: None,
        disk: None,
    }
}

struct Pool {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    config: DevqConfig,
    coordinator: Arc<Coordinator>,
}

fn pool(table: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DevqConfig::parse(&format!("[pool]\n{table}")).unwrap();
    config.server.state_dir = dir.path().join("state");
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool {
        dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

impl Pool {
    fn only(&self, node: Option<(&str, Arch, ResourceRequest)>) {
        for id in ["amd", "arm"] {
            self.backend.remove_worker(id);
        }
        if let Some((id, arch, total)) = node {
            self.backend.add_worker_info(worker(id, arch, total));
        }
    }

    fn add_arm(&self) {
        self.backend
            .add_worker_info(worker("arm", Arch::Arm64, size(8, 16)));
    }

    fn request(&self, key: &str, cpus: u64) -> JobRequest {
        self.config
            .any_arch(JobSpec {
                argv: vec!["cargo".into(), "test".into()],
                cpu: Some(cpus.to_string()),
                memory: Some(format!("{cpus}GiB")),
                image: Some("rust".into()),
                idempotency_key: Some(key.into()),
                class: Some("lint".into()),
                ..JobSpec::default()
            })
            .unwrap()
    }

    fn submit(&self, key: &str, cpus: u64) -> JobId {
        self.coordinator
            .submit(&alice(), &self.request(key, cpus))
            .unwrap()
            .job_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn status(&self, job: JobId) -> busfactory_devq_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    async fn run_for(&self, key: &str, seconds: u64) -> JobId {
        let job = self.submit(key, 1);
        self.tick().await;
        self.clock.advance(seconds * 1000);
        self.backend.finish(&service_name("local", job, 1), 0);
        self.tick().await;
        assert_eq!(self.status(job).state, JobState::Succeeded, "{key}");
        job
    }

    async fn queue(&self) -> Value {
        serde_json::to_value(self.coordinator.queue().await.unwrap()).unwrap()
    }

    fn differences(&self) -> Vec<busfactory_devq::audit::Entry> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "router_differs")
            .collect()
    }
}

async fn with_history(reopen: bool) -> (Pool, JobId) {
    let mut pool = pool("");
    pool.only(Some(("amd", Arch::Amd64, size(2, 4))));
    for n in 0..5 {
        pool.run_for(&format!("amd-{n}"), 20).await;
    }
    pool.only(Some(("arm", Arch::Arm64, size(8, 16))));
    for n in 0..5 {
        pool.run_for(&format!("arm-{n}"), 200).await;
    }
    pool.only(Some(("amd", Arch::Amd64, size(2, 4))));
    if reopen {
        let Pool {
            dir,
            clock,
            backend,
            config,
            coordinator,
        } = pool;
        drop(coordinator);
        let coordinator =
            Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
        pool = Pool {
            dir,
            clock,
            backend,
            config,
            coordinator,
        };
    }
    let blocker = pool.submit("blocker", 2);
    pool.tick().await;
    assert_eq!(
        pool.status(blocker).attempt.worker_id.as_deref(),
        Some("amd")
    );
    pool.add_arm();
    pool.clock.advance(5_000);
    let target = pool.submit("target", 1);
    pool.tick().await;
    (pool, target)
}

#[test]
fn the_router_setting_defaults_to_room_and_refuses_anything_else_747() {
    assert_eq!(
        serde_json::to_value(DevqConfig::default().pool).unwrap()["router"],
        "room"
    );
    let named = DevqConfig::parse("[pool]\nrouter = \"room\"\n").unwrap();
    assert_eq!(serde_json::to_value(named.pool).unwrap()["router"], "room");
    assert!(DevqConfig::parse("[pool]\nrouter = \"nearest\"\n").is_err());
}

#[tokio::test]
async fn the_queue_reports_the_router_and_a_count_that_starts_at_zero_747() {
    let pool = pool("");
    let queue = pool.queue().await;
    assert_eq!(queue["router"]["router"], "room");
    assert_eq!(queue["router"]["compared"], 0);
    assert_eq!(queue["router"]["differed"], 0);
}

#[tokio::test]
async fn every_placement_is_compared_and_agreeing_ones_are_not_audited_747() {
    let pool = pool("");
    pool.only(Some(("amd", Arch::Amd64, size(8, 16))));
    for n in 0..3 {
        pool.submit(&format!("job-{n}"), 1);
    }
    pool.tick().await;
    let queue = pool.queue().await;
    assert_eq!(queue["router"]["compared"], 3);
    assert_eq!(queue["router"]["differed"], 0);
    assert!(pool.differences().is_empty());
}

#[tokio::test]
async fn finish_would_wait_for_the_fast_arch_and_the_count_and_audit_say_so_without_moving_the_job_747(
) {
    let (pool, target) = with_history(false).await;
    let status = pool.status(target);
    assert_eq!(status.attempt.worker_id.as_deref(), Some("arm"));
    let queue = pool.queue().await;
    assert_eq!(queue["router"]["differed"], 1);
    assert!(queue["router"]["compared"].as_u64().unwrap() >= 12);
    let found = pool.differences();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].subject, target.to_string());
    assert_eq!(found[0].detail["placed"]["node"], "arm");
    assert_eq!(found[0].detail["other"]["waits_for"], "amd");
    let finish_seconds = found[0].detail["other"]["terms"]["finish_seconds"]
        .as_u64()
        .unwrap();
    let placed_seconds = found[0].detail["placed"]["terms"]["finish_seconds"]
        .as_u64()
        .unwrap();
    assert!(finish_seconds + 30 <= placed_seconds, "{found:?}");
}

#[tokio::test]
async fn the_run_time_history_is_read_back_from_the_journal_after_a_restart_747() {
    let (pool, target) = with_history(true).await;
    assert_eq!(
        pool.status(target).attempt.worker_id.as_deref(),
        Some("arm")
    );
    assert_eq!(pool.differences().len(), 1);
}

#[tokio::test]
async fn a_class_with_too_few_runs_is_not_trusted_and_agrees_with_the_room_rule_747() {
    let pool = pool("");
    pool.only(Some(("amd", Arch::Amd64, size(2, 4))));
    pool.run_for("one", 20).await;
    pool.only(Some(("arm", Arch::Arm64, size(8, 16))));
    pool.run_for("two", 200).await;
    pool.only(Some(("amd", Arch::Amd64, size(2, 4))));
    pool.submit("blocker", 2);
    pool.tick().await;
    pool.add_arm();
    let target = pool.submit("target", 1);
    pool.tick().await;
    assert_eq!(
        pool.status(target).attempt.worker_id.as_deref(),
        Some("arm")
    );
    assert_eq!(pool.queue().await["router"]["differed"], 0);
    assert!(pool.differences().is_empty());
}
