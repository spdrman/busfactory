use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, Backend, ServiceSpec, TaskState};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{AttemptId, JobId, JobRequest, JobState, ResourceRequest};
use clap::Parser;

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
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(workers: &[(&str, ResourceRequest)]) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, total) in workers {
        backend.add_worker(id, *total);
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Pool {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str, cpus: u64, timeout_seconds: u64, priority: Option<&str>) -> JobRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": timeout_seconds,
        "idempotency_key": key,
    });
    if let Some(priority) = priority {
        wanted["priority"] = priority.into();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Pool {
    async fn foreign(&self, cpus: u64) {
        let other = ServiceSpec {
            pool: "other".into(),
            job_id: JobId::new(),
            attempt_id: AttemptId::new(),
            attempt_number: 1,
            image: format!("registry.local/other@sha256:{}", "b".repeat(64)),
            command: vec!["sleep".into(), "infinity".into()],
            env: Default::default(),
            resources: size(cpus, 2),
            pids_limit: 64,
            platform: Default::default(),
            constraints: Vec::new(),
            secrets: Vec::new(),
            gpus: 0,
            caches: Vec::new(),
            binds: Vec::new(),
            reserve_memory_bytes: None,
        };
        self.backend.create(&other).await.unwrap();
    }

    fn submit(&self, key: &str, cpus: u64) -> JobId {
        self.send(request(key, cpus, 600, None))
    }

    fn send(&self, wanted: JobRequest) -> JobId {
        self.coordinator.submit(&alice(), &wanted).unwrap().job_id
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

    fn handed_over(&self, job: JobId) -> bool {
        self.backend.spec(&service_name("local", job, 1)).is_some()
    }

    async fn finish(&self, job: JobId) {
        self.backend.finish(&service_name("local", job, 1), 0);
        self.tick().await;
        assert_eq!(self.state(job), JobState::Succeeded);
    }
}

#[tokio::test]
async fn a_job_is_handed_to_swarm_only_when_a_worker_has_room_for_it() {
    let pool = pool(&[("w1", size(4, 8))]);
    let jobs: Vec<JobId> = ["a", "b", "c"].iter().map(|k| pool.submit(k, 2)).collect();
    pool.tick().await;
    assert_eq!(pool.state(jobs[0]), JobState::Running);
    assert_eq!(pool.state(jobs[1]), JobState::Running);
    assert_eq!(pool.state(jobs[2]), JobState::Queued);
    assert!(
        !pool.handed_over(jobs[2]),
        "no service for a job nobody has room for"
    );
    assert_eq!(pool.backend.creates(), 2);
    assert!(pool.backend.list_owned().await.unwrap().len() == 2);

    pool.finish(jobs[0]).await;
    assert_eq!(pool.state(jobs[2]), JobState::Running);
    assert_eq!(pool.backend.creates(), 3);
}

#[tokio::test]
async fn jobs_are_handed_over_in_submission_order() {
    let pool = pool(&[("w1", size(4, 8))]);
    let first = pool.submit("first", 4);
    pool.tick().await;
    assert_eq!(pool.state(first), JobState::Running);
    let waiting: Vec<JobId> = ["b", "c", "d", "e"]
        .iter()
        .map(|k| pool.submit(k, 2))
        .collect();
    pool.tick().await;
    assert!(waiting.iter().all(|j| !pool.handed_over(*j)));

    use JobState::{Queued, Running, Succeeded};
    pool.finish(first).await;
    let states: Vec<JobState> = waiting.iter().map(|j| pool.state(*j)).collect();
    assert_eq!(states, [Running, Running, Queued, Queued]);
    pool.finish(waiting[0]).await;
    let states: Vec<JobState> = waiting.iter().map(|j| pool.state(*j)).collect();
    assert_eq!(states, [Succeeded, Running, Running, Queued]);
}

#[tokio::test]
async fn an_early_big_job_is_not_starved_by_later_small_ones() {
    let pool = pool(&[("w1", size(4, 8))]);
    let small = pool.submit("small", 2);
    pool.tick().await;
    pool.clock.advance(60_000);
    let big = pool.submit("big", 4);
    let later: Vec<JobId> = ["s2", "s3", "s4"]
        .iter()
        .map(|k| pool.submit(k, 2))
        .collect();
    pool.tick().await;
    assert_eq!(pool.state(big), JobState::Queued);
    for job in &later {
        assert_eq!(
            pool.state(*job),
            JobState::Queued,
            "it would hold back the big job"
        );
        assert!(!pool.handed_over(*job));
    }

    pool.finish(small).await;
    assert_eq!(pool.state(big), JobState::Running);
    assert!(later.iter().all(|j| pool.state(*j) == JobState::Queued));

    pool.finish(big).await;
    assert_eq!(pool.state(later[0]), JobState::Running);
    assert_eq!(pool.state(later[1]), JobState::Running);
    assert_eq!(pool.state(later[2]), JobState::Queued);
}

#[tokio::test]
async fn a_later_job_fills_a_gap_only_when_it_cannot_delay_the_head() {
    let pool = pool(&[("w1", size(4, 8))]);
    let small = pool.submit("small", 2);
    pool.tick().await;
    pool.clock.advance(60_000);
    let big = pool.submit("big", 4);
    let long = pool.send(request("long", 2, 600, None));
    let short = pool.send(request("short", 2, 120, None));
    pool.tick().await;
    assert_eq!(pool.state(big), JobState::Queued);
    assert_eq!(pool.state(long), JobState::Queued);
    assert_eq!(
        pool.state(short),
        JobState::Running,
        "it ends before the big job could start"
    );
    assert_eq!(pool.state(small), JobState::Running);

    let pool = self::pool(&[("w1", size(8, 16))]);
    let half = pool.submit("half", 4);
    pool.tick().await;
    pool.clock.advance(60_000);
    let big = pool.submit("big", 6);
    let spare = pool.submit("spare", 2);
    let more = pool.submit("more", 2);
    pool.tick().await;
    assert_eq!(pool.state(big), JobState::Queued);
    assert_eq!(
        pool.state(spare),
        JobState::Running,
        "the big job leaves 2 CPUs unused"
    );
    assert_eq!(pool.state(more), JobState::Queued);
    pool.finish(half).await;
    assert_eq!(pool.state(big), JobState::Running);
}

#[tokio::test]
async fn a_more_urgent_job_goes_first_and_equal_ones_keep_their_order() {
    let pool = pool(&[("w1", size(4, 8))]);
    let busy = pool.submit("busy", 4);
    pool.tick().await;
    let low = pool.send(request("low", 4, 600, Some("low")));
    let normal = pool.send(request("normal", 4, 600, Some("normal")));
    let plain = pool.submit("plain", 4);
    let high = pool.send(request("high", 4, 600, Some("high")));
    pool.tick().await;

    let mut order = Vec::new();
    for done in [busy, high, normal, plain] {
        pool.finish(done).await;
        let running: Vec<JobId> = [low, normal, plain, high]
            .into_iter()
            .filter(|j| pool.state(*j) == JobState::Running)
            .collect();
        assert_eq!(running.len(), 1, "{running:?}");
        order.push(running[0]);
    }
    assert_eq!(order, [high, normal, plain, low]);
}

#[test]
fn the_priority_is_written_only_when_it_is_not_normal() {
    let plain = serde_json::to_value(request("a", 1, 600, None)).unwrap();
    assert!(
        plain.get("priority").is_none(),
        "older coordinators refuse unknown fields"
    );
    let normal = serde_json::to_value(request("a", 1, 600, Some("normal"))).unwrap();
    assert_eq!(plain, normal);
    let high = serde_json::to_value(request("a", 1, 600, Some("high"))).unwrap();
    assert_eq!(high["priority"], "high");
    let wrong = serde_json::json!({
        "argv": ["true"], "image": "rust", "resources": {"nano_cpus": 1, "memory_bytes": 1},
        "execution_timeout_seconds": 1, "idempotency_key": "k", "priority": "urgent",
    });
    assert!(serde_json::from_value::<JobRequest>(wrong).is_err());
}

#[tokio::test]
async fn a_job_is_pinned_to_the_worker_depot_picked_for_it() {
    let pool = pool(&[("roomy", size(8, 16)), ("snug", size(2, 8))]);
    let job = pool.submit("a", 1);
    pool.tick().await;
    let spec = pool.backend.spec(&service_name("local", job, 1)).unwrap();
    assert!(
        spec.constraints.contains(&"node.id==roomy".to_string()),
        "most room left, and Swarm may not move it: {:?}",
        spec.constraints
    );
    assert!(spec
        .constraints
        .contains(&"node.labels.depot.enabled==true".to_string()));
    let status = pool.coordinator.status(&alice(), job).unwrap();
    assert_eq!(status.attempt.worker_id.as_deref(), Some("roomy"));
}

#[tokio::test]
async fn a_waiting_job_says_where_it_is_in_the_queue() {
    let pool = pool(&[("w1", size(4, 8))]);
    let busy = pool.submit("busy", 4);
    pool.tick().await;
    let next = pool.submit("next", 4);
    let after = pool.submit("after", 4);
    pool.tick().await;
    assert!(
        pool.reason(next).contains("number 1 in the queue"),
        "{}",
        pool.reason(next)
    );
    assert!(
        pool.reason(after).contains("number 2 in the queue"),
        "{}",
        pool.reason(after)
    );
    pool.finish(busy).await;
    assert!(
        pool.reason(after).contains("number 1 in the queue"),
        "{}",
        pool.reason(after)
    );
}

#[test]
fn run_and_submit_take_a_priority() {
    for action in ["run", "submit"] {
        for (level, parsed_as) in [("low", "Low"), ("normal", "Normal"), ("high", "High")] {
            let parsed = DepotCli::try_parse_from([
                "depot",
                action,
                "--priority",
                level,
                "--profile",
                "lint",
                "--",
                "true",
            ]);
            let job = match parsed.map(|c| c.action) {
                Ok(Some(Action::Run { job, .. } | Action::Submit(job))) => job,
                other => panic!("{action} --priority {level}: {other:?}"),
            };
            assert!(
                format!("{job:?}").contains(&format!("priority: {parsed_as}")),
                "{job:?}"
            );
        }
        let refused =
            DepotCli::try_parse_from(["depot", action, "--priority", "urgent", "--", "true"]);
        assert!(refused.is_err());
    }
}

#[tokio::test]
async fn a_head_that_cannot_tell_when_it_starts_does_not_hold_up_the_queue() {
    let pool = pool(&[("w1", size(8, 16))]);
    pool.foreign(4).await;
    let big = pool.submit("big", 6);
    let small = pool.submit("small", 1);
    pool.tick().await;
    assert_eq!(pool.state(big), JobState::Queued);
    assert_eq!(
        pool.state(small),
        JobState::Running,
        "depot can't see when the other pool's 4 CPUs come back, so it must not reserve for the big job"
    );
}

#[tokio::test]
async fn room_held_outside_depot_counts_on_top_of_depot_jobs() {
    let pool = pool(&[("w1", size(8, 16))]);
    let lost = pool.submit("lost", 2);
    pool.tick().await;
    pool.backend
        .set_task(&service_name("local", lost, 1), TaskState::Orphaned, None);
    pool.tick().await;
    assert_eq!(pool.state(lost), JobState::OutcomeUnknown);
    pool.foreign(4).await;
    let next = pool.submit("next", 3);
    pool.tick().await;
    assert_eq!(
        pool.state(next),
        JobState::Queued,
        "2 CPUs may still run the lost job and 4 belong to another pool, so 2 are left"
    );
    assert!(!pool.handed_over(next));
}
