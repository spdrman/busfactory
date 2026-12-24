use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, JobSpec};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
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
    config: DepotConfig,
    coordinator: Arc<Coordinator>,
}

fn pool(amd: Option<ResourceRequest>, arm: Option<ResourceRequest>, share: Option<f64>) -> Pool {
    build(amd, arm, share, false)
}

fn keyed_pool(
    amd: Option<ResourceRequest>,
    arm: Option<ResourceRequest>,
    share: Option<f64>,
) -> Pool {
    build(amd, arm, share, true)
}

fn build(
    amd: Option<ResourceRequest>,
    arm: Option<ResourceRequest>,
    share: Option<f64>,
    runners: bool,
) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    if let Some(total) = amd {
        backend.add_worker_info(worker("amd", Arch::Amd64, total));
    }
    if let Some(total) = arm {
        backend.add_worker_info(worker("arm", Arch::Arm64, total));
    }
    let share = share.map_or(String::new(), |s| {
        format!("arch_share = {{ arm64 = {s} }}\n")
    });
    let engines = if runners {
        "node_engines = { amd = \"tcp://127.0.0.1:1\", arm = \"tcp://127.0.0.1:1\" }\n"
    } else {
        ""
    };
    let mut config = DepotConfig::parse(&format!("[pool]\n{engines}{share}")).unwrap();
    config.server.state_dir = dir.path().join("state");
    if runners {
        config.server.worker_url = Some("https://coordinator.local:8787".into());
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
    Pool {
        dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

fn big() -> Option<ResourceRequest> {
    Some(size(32, 64))
}

fn spec(key: &str, cpus: u64) -> JobSpec {
    JobSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some(cpus.to_string()),
        memory: Some(format!("{cpus}GiB")),
        image: Some("rust".into()),
        idempotency_key: Some(key.into()),
        ..JobSpec::default()
    }
}

impl Pool {
    fn any_request(&self, key: &str, cpus: u64) -> JobRequest {
        self.config.any_arch(spec(key, cpus)).unwrap()
    }

    fn any_job(&self, key: &str, cpus: u64) -> JobId {
        self.submit(&self.any_request(key, cpus))
    }

    fn keyed_any(&self, key: &str, cache: &str) -> JobId {
        let request = self
            .config
            .any_arch(JobSpec {
                cache_key: Some(cache.into()),
                ..spec(key, 1)
            })
            .unwrap();
        self.submit(&request)
    }

    fn submit(&self, request: &JobRequest) -> JobId {
        self.coordinator.submit(&alice(), request).unwrap().job_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    fn state(&self, job: JobId) -> JobState {
        self.status(job).state
    }

    fn worker_of(&self, job: JobId) -> Option<String> {
        self.status(job).attempt.worker_id
    }

    fn running_on(&self, jobs: &[JobId], node: &str) -> usize {
        jobs.iter()
            .filter(|j| self.state(**j) != JobState::Queued)
            .filter(|j| self.worker_of(**j).as_deref() == Some(node))
            .count()
    }

    fn job_count(&self) -> usize {
        self.coordinator
            .list(&alice(), &ListQuery::default())
            .unwrap()
            .jobs
            .len()
    }

    fn finish(&self, job: JobId, exit: i32) {
        self.backend.finish(&service_name("local", job, 1), exit);
    }
}

async fn batch(pool: &Pool, jobs: usize) -> Vec<JobId> {
    let all: Vec<JobId> = (0..jobs)
        .map(|n| pool.any_job(&format!("job-{n}"), 1))
        .collect();
    pool.tick().await;
    all
}

#[test]
fn arch_share_is_read_from_the_pool_table_and_defaults_to_empty_742() {
    assert_eq!(
        serde_json::to_value(DepotConfig::default().pool).unwrap()["arch_share"],
        serde_json::json!({})
    );
    let config = DepotConfig::parse("[pool]\narch_share = { arm64 = 0.25 }\n").unwrap();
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
        let refused = DepotConfig::parse(text).and_then(|c| c.validate());
        assert!(refused.is_err(), "{text} was accepted");
    }
    let fine =
        DepotConfig::parse("[pool]\narch_share = { arm64 = 0.25 }\n").and_then(|c| c.validate());
    assert!(fine.is_ok());
}

#[test]
fn an_any_request_is_one_request_with_both_images_and_a_plain_one_has_none_742() {
    let pool = pool(big(), big(), None);
    let request = pool.any_request("a", 1);
    let json = serde_json::to_value(&request).unwrap();
    let alternatives = json["alternatives"].as_array().unwrap();
    let images: Vec<&str> = alternatives
        .iter()
        .map(|a| a["image"].as_str().unwrap())
        .collect();
    assert_eq!(images, ["rust", "rust-arm64"]);
    let plain = pool.config.request(spec("b", 1)).unwrap();
    assert!(serde_json::to_value(plain)
        .unwrap()
        .get("alternatives")
        .is_none());
    let mut only_amd = pool.config.clone();
    only_amd.images.remove("rust-arm64");
    let single = only_amd.any_arch(spec("c", 1)).unwrap();
    assert!(serde_json::to_value(single)
        .unwrap()
        .get("alternatives")
        .is_none());
}

#[test]
fn a_request_from_before_alternatives_still_parses_742() {
    let old: JobRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "old",
    }))
    .unwrap();
    assert!(old.alternatives.is_empty());
}

#[test]
fn alternatives_that_do_not_match_the_approved_images_are_refused_at_admission_742() {
    let pool = pool(big(), big(), None);
    let mut request = pool.any_request("a", 1);
    request.alternatives[1].image = "rust".into();
    assert!(pool.config.admit(&request).is_err());
    let mut unknown = pool.any_request("b", 1);
    unknown.alternatives[1].image = "nothing".into();
    assert!(pool.config.admit(&unknown).is_err());
}

#[tokio::test]
async fn a_success_runs_the_command_once_and_never_starts_a_second_run_742() {
    let pool = pool(big(), big(), None);
    let job = pool.any_job("one", 1);
    pool.tick().await;
    assert_ne!(pool.state(job), JobState::Queued);
    pool.finish(job, 0);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Succeeded);
    assert_eq!(pool.backend.creates(), 1);
    assert_eq!(pool.job_count(), 1);
}

#[tokio::test]
async fn a_red_command_stays_red_and_does_not_run_again_on_the_other_arch_742() {
    let pool = pool(big(), big(), None);
    let job = pool.any_job("red", 1);
    pool.tick().await;
    pool.finish(job, 1);
    pool.tick().await;
    pool.tick().await;
    let state = pool.state(job);
    assert!(
        state.is_terminal() && state != JobState::Succeeded,
        "{state:?}"
    );
    assert_eq!(pool.backend.creates(), 1);
    assert_eq!(pool.job_count(), 1);
}

#[tokio::test]
async fn the_attempt_records_the_chosen_platform_and_image_742() {
    let pool = pool(None, big(), None);
    let job = pool.any_job("arm-only", 1);
    pool.tick().await;
    let status = pool.status(job);
    assert_eq!(status.attempt.worker_id.as_deref(), Some("arm"));
    assert_eq!(status.request.platform.arch, Arch::Arm64);
    assert_eq!(status.request.image, "rust-arm64");
    let spec = pool.backend.spec(&service_name("local", job, 1)).unwrap();
    assert_eq!(spec.platform.arch, Arch::Arm64);
    assert!(spec.image.contains("depot-rust"));
}

#[tokio::test]
async fn submitting_the_same_any_request_again_after_placement_is_a_repeat_742() {
    let pool = pool(None, big(), None);
    let request = pool.any_request("again", 1);
    let first = pool.submit(&request);
    pool.tick().await;
    let again = pool.coordinator.submit(&alice(), &request).unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.job_id, first);
}

#[tokio::test]
async fn a_full_node_sends_the_job_to_the_other_arch_742() {
    let pool = pool(big(), Some(size(1, 1)), Some(0.9));
    let jobs: Vec<JobId> = (0..3)
        .map(|n| pool.any_job(&format!("big-{n}"), 2))
        .collect();
    pool.tick().await;
    assert_eq!(pool.running_on(&jobs, "arm"), 0);
    assert_eq!(pool.running_on(&jobs, "amd"), 3);
    let pool = self::pool(Some(size(1, 1)), big(), Some(0.1));
    let jobs: Vec<JobId> = (0..3)
        .map(|n| pool.any_job(&format!("big-{n}"), 2))
        .collect();
    pool.tick().await;
    assert_eq!(pool.running_on(&jobs, "amd"), 0);
    assert_eq!(pool.running_on(&jobs, "arm"), 3);
}

#[tokio::test]
async fn a_pool_with_no_node_of_one_arch_runs_the_job_on_the_other_742() {
    for (amd, arm, node) in [(big(), None, "amd"), (None, big(), "arm")] {
        let pool = pool(amd, arm, Some(0.5));
        let job = pool.any_job("only", 1);
        pool.tick().await;
        assert_eq!(pool.worker_of(job).as_deref(), Some(node));
    }
}

#[tokio::test]
async fn with_both_nodes_free_a_batch_follows_the_share_742() {
    let pool = pool(big(), big(), Some(0.25));
    let jobs = batch(&pool, 8).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 2);
    assert_eq!(pool.running_on(&jobs, "amd"), 6);
}

#[tokio::test]
async fn a_share_of_one_half_splits_a_batch_evenly_742() {
    let pool = pool(big(), big(), Some(0.5));
    let jobs = batch(&pool, 8).await;
    assert_eq!(pool.running_on(&jobs, "arm"), 4);
    assert_eq!(pool.running_on(&jobs, "amd"), 4);
}

#[tokio::test]
async fn without_a_share_the_placement_score_decides_among_both_arches_742() {
    let pool = pool(big(), big(), None);
    let jobs = batch(&pool, 6).await;
    assert_eq!(
        pool.running_on(&jobs, "arm") + pool.running_on(&jobs, "amd"),
        6
    );
    assert!(pool.running_on(&jobs, "arm") > 0);
    assert!(pool.running_on(&jobs, "amd") > 0);
}

#[tokio::test]
async fn a_queued_any_job_survives_a_coordinator_restart_and_then_runs_742() {
    let pool = pool(Some(size(1, 1)), Some(size(1, 1)), None);
    let job = pool.any_job("waits", 1);
    let blocker_a = pool.any_job("a", 1);
    let blocker_b = pool.any_job("b", 1);
    pool.tick().await;
    let waiting = [job, blocker_a, blocker_b]
        .into_iter()
        .find(|j| pool.state(*j) == JobState::Queued)
        .unwrap();
    let running = [job, blocker_a, blocker_b]
        .into_iter()
        .filter(|j| *j != waiting)
        .collect::<Vec<_>>();
    let Pool {
        dir,
        clock,
        backend,
        config,
        coordinator,
    } = pool;
    drop(coordinator);
    let reopened = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    for done in running {
        backend.finish(&service_name("local", done, 1), 0);
    }
    for _ in 0..4 {
        reopened.reconcile().await.unwrap();
    }
    let status = reopened.status(&alice(), waiting).unwrap();
    assert_ne!(status.state, JobState::Queued);
    assert!(!status.request.alternatives.is_empty());
    drop(dir);
}

#[tokio::test]
async fn one_cache_key_runs_one_job_at_a_time_across_both_arches_742() {
    let pool = keyed_pool(big(), big(), Some(0.5));
    let first = pool.keyed_any("first", "feature-x");
    let second = pool.keyed_any("second", "feature-x");
    pool.tick().await;
    assert_ne!(pool.state(first), JobState::Queued);
    assert_eq!(pool.state(second), JobState::Queued);
    let reason = pool.status(second).reason.unwrap_or_default();
    assert!(reason.contains("waits for job"), "{reason}");
}

#[tokio::test]
async fn a_warm_cache_on_one_arch_attracts_the_next_job_over_the_share_742() {
    let pool = keyed_pool(None, big(), Some(0.0));
    let first = pool.keyed_any("first", "feature-x");
    pool.tick().await;
    assert_eq!(pool.worker_of(first).as_deref(), Some("arm"));
    pool.coordinator.cancel(&alice(), first).unwrap();
    pool.tick().await;
    pool.backend
        .add_worker_info(worker("amd", Arch::Amd64, size(32, 64)));
    let second = pool.keyed_any("second", "feature-x");
    pool.tick().await;
    assert_eq!(pool.worker_of(second).as_deref(), Some("arm"));
    let other = pool.any_job("unkeyed", 1);
    pool.tick().await;
    assert_eq!(pool.worker_of(other).as_deref(), Some("amd"));
}

#[tokio::test]
async fn a_job_is_unschedulable_only_when_neither_arch_could_ever_hold_it_742() {
    let pool = pool(Some(size(2, 4)), Some(size(4, 8)), None);
    let fits_arm = pool.any_job("fits-arm", 3);
    pool.tick().await;
    assert_eq!(pool.worker_of(fits_arm).as_deref(), Some("arm"));
    let too_big = pool.any_job("too-big", 6);
    pool.tick().await;
    assert_eq!(pool.state(too_big), JobState::Unschedulable);
}

#[tokio::test]
async fn the_head_of_the_queue_explains_room_on_both_arches_and_not_a_platform_clash_742() {
    let pool = pool(Some(size(2, 4)), Some(size(2, 4)), None);
    pool.any_job("fill-a", 2);
    pool.any_job("fill-b", 2);
    let waiting = pool.any_job("waiting", 2);
    pool.tick().await;
    assert_eq!(pool.state(waiting), JobState::Queued);
    let status: Value = serde_json::to_value(pool.status(waiting)).unwrap();
    let nodes = status["placement"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    for node in nodes {
        let kinds: Vec<&str> = node["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["kind"].as_str().unwrap())
            .collect();
        assert!(!kinds.contains(&"platform"), "{node}");
        assert!(!kinds.is_empty(), "{node}");
    }
}

#[tokio::test]
async fn pinned_jobs_that_only_mention_alternatives_do_not_count_for_the_share_742() {
    let pool = pool(big(), big(), Some(0.25));
    for n in 0..2 {
        let mut pinned = pool
            .config
            .request(spec(&format!("pinned-{n}"), 1))
            .unwrap();
        pinned.argv = vec!["grep".into(), "alternatives".into()];
        pool.submit(&pinned);
    }
    pool.tick().await;
    let job = pool.any_job("any", 1);
    pool.tick().await;
    assert_eq!(pool.worker_of(job).as_deref(), Some("amd"));
}

#[tokio::test]
async fn a_queued_any_job_still_runs_after_the_image_of_the_other_arch_is_gone_742() {
    let pool = pool(None, big(), None);
    let job = pool.any_job("waits", 1);
    let Pool {
        dir,
        clock,
        backend,
        mut config,
        coordinator,
    } = pool;
    drop(coordinator);
    config.images.remove("rust");
    let reopened = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    for _ in 0..3 {
        reopened.reconcile().await.unwrap();
    }
    let status = reopened.status(&alice(), job).unwrap();
    assert_eq!(
        status.attempt.worker_id.as_deref(),
        Some("arm"),
        "{:?}",
        status.reason
    );
    assert_eq!(backend.creates(), 1);
    drop(dir);
}
