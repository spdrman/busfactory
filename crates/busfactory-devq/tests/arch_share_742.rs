use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image, JobSpec};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{
    Arch, Availability, JobId, JobState, Platform, ResourceRequest, WorkerInfo,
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
    _dir: tempfile::TempDir,
    config: DevqConfig,
    coordinator: Arc<Coordinator>,
}

fn pool(amd: ResourceRequest, arm: ResourceRequest, share: Option<f64>) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker_info(worker("amd", Arch::Amd64, amd));
    backend.add_worker_info(worker("arm", Arch::Arm64, arm));
    let mut config = DevqConfig::default();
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
    if let Some(share) = share {
        config.pool.arch_share.insert(Arch::Arm64, share);
    }
    let coordinator = Coordinator::open(config.clone(), None, backend, clock).unwrap();
    Pool {
        _dir: dir,
        config,
        coordinator,
    }
}

impl Pool {
    fn submit_pair(&self, key: &str, cpus: u64) -> Vec<JobId> {
        let spec = JobSpec {
            argv: vec!["cargo".into(), "test".into()],
            cpu: Some(cpus.to_string()),
            memory: Some(format!("{cpus}GiB")),
            image: Some("rust".into()),
            idempotency_key: Some(key.into()),
            ..JobSpec::default()
        };
        self.config
            .fan_out(spec)
            .unwrap()
            .iter()
            .map(|request| self.coordinator.submit(&alice(), request).unwrap().job_id)
            .collect()
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    fn worker_of(&self, job: JobId) -> Option<String> {
        self.coordinator
            .status(&alice(), job)
            .unwrap()
            .attempt
            .worker_id
    }

    fn running_on(&self, jobs: &[JobId], node: &str) -> usize {
        jobs.iter()
            .filter(|j| self.state(**j) != JobState::Queued)
            .filter(|j| self.worker_of(**j).as_deref() == Some(node))
            .count()
    }

    fn reason(&self, job: JobId) -> String {
        serde_json::to_value(self.coordinator.status(&alice(), job).unwrap()).unwrap()["reason"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

async fn batch(pool: &Pool, pairs: usize) -> Vec<JobId> {
    let mut all = Vec::new();
    for n in 0..pairs {
        all.extend(pool.submit_pair(&format!("pair-{n}"), 1));
    }
    pool.tick().await;
    all
}

#[test]
fn arch_share_is_read_from_the_pool_table_and_defaults_to_empty_742() {
    assert_eq!(
        serde_json::to_value(DevqConfig::default().pool).unwrap()["arch_share"],
        serde_json::json!({})
    );
    let config = DevqConfig::parse("[pool]\narch_share = { arm64 = 0.25 }\n").unwrap();
    assert_eq!(config.pool.arch_share.get(&Arch::Arm64), Some(&0.25));
}

#[test]
fn arch_share_outside_zero_to_one_or_for_an_unknown_arch_is_refused_742() {
    for text in [
        "[pool]\narch_share = { arm64 = 1.5 }\n",
        "[pool]\narch_share = { arm64 = -0.1 }\n",
        "[pool]\narch_share = { amd64 = 0.6, arm64 = 0.6 }\n",
        "[pool]\narch_share = { riscv = 0.25 }\n",
    ] {
        let refused = DevqConfig::parse(text).and_then(|c| c.validate());
        assert!(refused.is_err(), "{text} was accepted");
    }
    let fine =
        DevqConfig::parse("[pool]\narch_share = { arm64 = 0.25 }\n").and_then(|c| c.validate());
    assert!(fine.is_ok());
}

#[test]
fn the_two_jobs_of_an_any_run_carry_one_pair_id_and_a_plain_job_has_none_742() {
    let pool = pool(size(4, 8), size(4, 8), None);
    let spec = |key: &str| JobSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        image: Some("rust".into()),
        idempotency_key: Some(key.into()),
        ..JobSpec::default()
    };
    let pair = pool.config.fan_out(spec("a")).unwrap();
    assert_eq!(pair.len(), 2);
    let ids: Vec<Value> = pair
        .iter()
        .map(|r| serde_json::to_value(r).unwrap()["arch_group"].clone())
        .collect();
    assert!(ids[0].is_string(), "{ids:?}");
    assert_eq!(ids[0], ids[1]);
    let other = pool.config.fan_out(spec("b")).unwrap();
    let other_id = serde_json::to_value(&other[0]).unwrap()["arch_group"].clone();
    assert_ne!(other_id, ids[0]);
    let plain = pool.config.request(spec("c")).unwrap();
    assert!(serde_json::to_value(plain)
        .unwrap()
        .get("arch_group")
        .is_none());
}

#[tokio::test]
async fn with_both_nodes_free_a_batch_follows_the_share_and_runs_each_pair_once_742() {
    let pool = pool(size(32, 64), size(32, 64), Some(0.25));
    let jobs = batch(&pool, 8).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 2);
    assert_eq!(pool.running_on(&jobs, "amd"), 6);
    let waiting = jobs
        .iter()
        .filter(|j| pool.state(**j) == JobState::Queued)
        .count();
    assert_eq!(waiting, 8);
}

#[tokio::test]
async fn a_share_of_one_half_splits_a_batch_evenly_742() {
    let pool = pool(size(32, 64), size(32, 64), Some(0.5));
    let jobs = batch(&pool, 8).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 4);
    assert_eq!(pool.running_on(&jobs, "amd"), 4);
}

#[tokio::test]
async fn when_the_arm_node_is_full_every_job_goes_to_amd64_742() {
    let pool = pool(size(32, 64), size(1, 1), Some(0.5));
    let jobs = pool_batch_of_two_cpu(&pool, 4).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 0);
    assert_eq!(pool.running_on(&jobs, "amd"), 4);
}

#[tokio::test]
async fn when_the_amd_node_is_full_every_job_goes_to_arm64_even_over_a_small_share_742() {
    let pool = pool(size(1, 1), size(32, 64), Some(0.25));
    let jobs = pool_batch_of_two_cpu(&pool, 4).await;
    assert_eq!(pool.running_on(&jobs, "amd"), 0);
    assert_eq!(pool.running_on(&jobs, "arm"), 4);
}

async fn pool_batch_of_two_cpu(pool: &Pool, pairs: usize) -> Vec<JobId> {
    let mut all = Vec::new();
    for n in 0..pairs {
        all.extend(pool.submit_pair(&format!("big-{n}"), 2));
    }
    pool.tick().await;
    all
}

#[tokio::test]
async fn without_a_share_both_jobs_of_a_pair_still_start_as_before_742() {
    let pool = pool(size(32, 64), size(32, 64), None);
    let jobs = batch(&pool, 3).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 3);
    assert_eq!(pool.running_on(&jobs, "amd"), 3);
}

#[tokio::test]
async fn the_job_that_waits_for_its_pair_says_so_742() {
    let pool = pool(size(32, 64), size(32, 64), Some(0.25));
    let pair = pool.submit_pair("one", 1);
    pool.tick().await;
    let waiting: Vec<JobId> = pair
        .iter()
        .copied()
        .filter(|j| pool.state(*j) == JobState::Queued)
        .collect();
    assert_eq!(waiting.len(), 1);
    let reason = pool.reason(waiting[0]);
    assert!(reason.contains("pair"), "{reason}");
}

#[tokio::test]
async fn a_pair_whose_first_job_was_cancelled_does_not_leave_the_other_waiting_742() {
    let pool = pool(size(32, 64), size(32, 64), Some(0.25));
    let pair = pool.submit_pair("one", 1);
    pool.tick().await;
    let started = pair
        .iter()
        .copied()
        .find(|j| pool.state(*j) != JobState::Queued)
        .unwrap();
    let held = pair.iter().copied().find(|j| *j != started).unwrap();
    pool.coordinator.cancel(&alice(), started).unwrap();
    pool.tick().await;
    assert_ne!(pool.state(held), JobState::Queued);
}

#[tokio::test]
async fn a_pair_that_fits_nowhere_is_unschedulable_and_does_not_wait_for_its_pair_742() {
    let pool = pool(size(1, 1), size(1, 1), Some(0.25));
    let pair = pool.submit_pair("huge", 2);
    pool.tick().await;
    for job in pair {
        assert_eq!(pool.state(job), JobState::Unschedulable);
        assert!(!pool.reason(job).contains("pair"), "{}", pool.reason(job));
    }
}
