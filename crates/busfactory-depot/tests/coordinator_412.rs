//! #412: the coordinator against the fake backend and a clock that only moves when told to.

use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::backend::{service_name, Backend, BackendErrorKind, TaskState};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::snapshot::{
    pack, EntryKind, ManifestEntry, PackOptions, LuggageManifest,
};
use busfactory_depot_core::{
    ErrorCode, JobId, JobRequest, JobState, OomEvidence, OutcomeKind, ResourceRequest,
};

const GIB: u64 = 1 << 30;

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn config(dir: &std::path::Path) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config
}

fn open(
    config: DepotConfig,
    backend: &Arc<FakeBackend>,
    clock: &Arc<FakeClock>,
) -> Arc<Coordinator> {
    Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap()
}

/// One 4 CPU, 8 GiB worker.
fn rig_with(change: impl FnOnce(&mut DepotConfig)) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker("w1", resources(4, 8));
    let mut config = config(dir.path());
    change(&mut config);
    let coordinator = open(config, &backend, &clock);
    Rig {
        dir,
        clock,
        backend,
        coordinator,
    }
}

fn rig() -> Rig {
    rig_with(|_| {})
}

fn resources(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn request(key: &str, cpus: u64) -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

fn who(name: &str, operator: bool) -> Principal {
    Principal {
        name: name.into(),
        operator,
    }
}

fn alice() -> Principal {
    who("alice", false)
}

impl Rig {
    fn submit(&self, key: &str, cpus: u64) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, cpus))
            .unwrap()
            .job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
    }

    fn name(&self, job: JobId) -> String {
        let number = self
            .coordinator
            .status(&alice(), job)
            .unwrap()
            .attempt
            .number;
        service_name("local", job, number)
    }

    /// Drops the coordinator and starts another on the same state, as after a kill.
    fn restart(self) -> Rig {
        let Rig {
            dir,
            clock,
            backend,
            coordinator,
        } = self;
        let config = coordinator.config().as_ref().clone();
        drop(coordinator);
        let coordinator = open(config, &backend, &clock);
        Rig {
            dir,
            clock,
            backend,
            coordinator,
        }
    }
}

#[tokio::test]
async fn accepted_jobs_survive_a_restart_and_run_once() {
    let rig = rig();
    let running = rig.submit("a", 4);
    rig.tick().await;
    rig.tick().await;
    let waiting = rig.submit("b", 4);
    let rig = rig.restart();
    assert_eq!(rig.state(running), JobState::Running);
    assert_eq!(rig.state(waiting), JobState::Queued);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(waiting), JobState::Queued);
    rig.backend.push_log(&rig.name(running), "ok\n");
    rig.backend.finish(&rig.name(running), 0);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(running), JobState::Succeeded);
    assert_eq!(rig.state(waiting), JobState::Running);
    assert_eq!(rig.backend.creates(), 2);
    // The service is gone, the result and the output are not.
    assert!(rig
        .backend
        .inspect(&service_name("local", running, 1))
        .await
        .unwrap()
        .is_none());
    let rig = rig.restart();
    let page = rig
        .coordinator
        .logs(&alice(), running, 0, 1024)
        .await
        .unwrap();
    assert_eq!(page.chunks[0].data, "ok\n");
    assert!(page.eof && !page.truncated);
    let outcome = rig
        .coordinator
        .status(&alice(), running)
        .unwrap()
        .attempt
        .outcome
        .unwrap();
    assert_eq!(
        (outcome.outcome, outcome.command_exit_code),
        (OutcomeKind::Succeeded, Some(0))
    );
}

#[tokio::test]
async fn a_lost_create_response_is_adopted_and_a_create_that_never_happened_is_made() {
    for kind in [BackendErrorKind::Ambiguous, BackendErrorKind::Unavailable] {
        let rig = rig();
        let job = rig.submit("a", 1);
        rig.backend.fail_next_create(kind);
        rig.tick().await;
        assert_eq!(rig.state(job), JobState::Submitted, "{kind:?}");
        let rig = rig.restart();
        rig.tick().await;
        rig.tick().await;
        assert_eq!(rig.state(job), JobState::Running, "{kind:?}");
        assert_eq!(rig.backend.creates(), 1, "{kind:?}");
    }
}

#[tokio::test]
async fn a_service_that_vanishes_is_unknown_and_only_an_acknowledged_retry_runs_again() {
    let rig = rig();
    let job = rig.submit("a", 1);
    rig.tick().await;
    rig.tick().await;
    rig.backend.remove(&rig.name(job)).await.unwrap();
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::OutcomeUnknown);
    assert_eq!(rig.backend.creates(), 1);
    let refused = rig.coordinator.retry(&alice(), job, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RetryNeedsAcknowledge);
    let retried = rig.coordinator.retry(&alice(), job, true).unwrap();
    assert_eq!(
        (retried.attempt_number, retried.previous_outcome_unknown),
        (2, true)
    );
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Running);
    assert_eq!(rig.backend.creates(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_submissions_with_one_key_make_one_job() {
    let rig = rig();
    let all: Vec<_> = (0..16)
        .map(|_| {
            let coordinator = rig.coordinator.clone();
            tokio::spawn(async move { coordinator.submit(&alice(), &request("same", 1)).unwrap() })
        })
        .collect();
    let mut ids = Vec::new();
    let mut fresh = 0;
    for task in all {
        let answer = task.await.unwrap();
        ids.push(answer.job_id);
        fresh += u32::from(!answer.deduplicated);
    }
    ids.dedup();
    assert_eq!((ids.len(), fresh), (1, 1));
    assert_eq!(
        rig.coordinator
            .list(&alice(), &ListQuery::default())
            .unwrap()
            .jobs
            .len(),
        1
    );
    // The same key with other content is a conflict; another principal has keys of its own.
    let conflict = rig
        .coordinator
        .submit(&alice(), &request("same", 2))
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::IdempotencyConflict);
    let bob = rig
        .coordinator
        .submit(&who("bob", false), &request("same", 2))
        .unwrap();
    assert!(!bob.deduplicated);
}

#[tokio::test]
async fn ownership_is_enforced() {
    let rig = rig();
    let job = rig.submit("a", 1);
    let bob = who("bob", false);
    for code in [
        rig.coordinator.status(&bob, job).unwrap_err().code,
        rig.coordinator.cancel(&bob, job).unwrap_err().code,
        rig.coordinator.retry(&bob, job, true).unwrap_err().code,
        rig.coordinator
            .logs(&bob, job, 0, 10)
            .await
            .unwrap_err()
            .code,
        rig.coordinator.wait(&bob, job, 0).await.unwrap_err().code,
    ] {
        assert_eq!(code, ErrorCode::PermissionDenied);
    }
    assert!(rig
        .coordinator
        .list(&bob, &ListQuery::default())
        .unwrap()
        .jobs
        .is_empty());
    assert_eq!(rig.state(job), JobState::Queued);
    let boss = who("ops", true);
    assert_eq!(
        rig.coordinator
            .list(&boss, &ListQuery::default())
            .unwrap()
            .jobs
            .len(),
        1
    );
}

#[tokio::test]
async fn quotas_bound_what_is_accepted_and_what_is_outstanding() {
    let rig = rig_with(|c| {
        c.pool.max_accepted_jobs = 3;
        c.pool.max_outstanding_services = 2;
    });
    let jobs: Vec<JobId> = ["a", "b", "c"].iter().map(|k| rig.submit(k, 1)).collect();
    let full = rig
        .coordinator
        .submit(&alice(), &request("d", 1))
        .unwrap_err();
    assert_eq!(full.code, ErrorCode::QuotaExceeded);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.backend.creates(), 2);
    assert_eq!(rig.state(jobs[2]), JobState::Queued);
    // A finished job leaves the quota and the ceiling.
    rig.backend.finish(&rig.name(jobs[0]), 1);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(jobs[0]), JobState::Failed);
    assert_eq!(rig.state(jobs[2]), JobState::Running);
    rig.submit("d", 1);
    // Over the per-job cap.
    let big = rig
        .coordinator
        .submit(&alice(), &request("e", 64))
        .unwrap_err();
    assert_eq!(big.code, ErrorCode::ResourceCapExceeded);
}

#[tokio::test]
async fn list_pages_newest_first_and_filters() {
    let rig = rig();
    let jobs: Vec<JobId> = ["a", "b", "c"].iter().map(|k| rig.submit(k, 1)).collect();
    let first = rig
        .coordinator
        .list(
            &alice(),
            &ListQuery {
                limit: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        first.jobs.iter().map(|j| j.id).collect::<Vec<_>>(),
        [jobs[2], jobs[1]]
    );
    let query = ListQuery {
        cursor: first.next_cursor,
        ..Default::default()
    };
    let rest = rig.coordinator.list(&alice(), &query).unwrap();
    assert_eq!((rest.jobs[0].id, rest.next_cursor), (jobs[0], None));
    let query = ListQuery {
        state: Some(JobState::Running),
        ..Default::default()
    };
    assert!(rig
        .coordinator
        .list(&alice(), &query)
        .unwrap()
        .jobs
        .is_empty());
}

#[tokio::test(start_paused = true)]
async fn wait_is_bounded_and_leaves_the_job_alone() {
    let rig = rig();
    let job = rig.submit("a", 1);
    let expired = rig.coordinator.wait(&alice(), job, 5_000).await.unwrap();
    assert!(!expired.terminal);
    assert_eq!(expired.job.state, JobState::Queued);
    let coordinator = rig.coordinator.clone();
    let waiter =
        tokio::spawn(async move { coordinator.wait(&alice(), job, 20_000).await.unwrap() });
    tokio::task::yield_now().await;
    rig.tick().await;
    rig.tick().await;
    rig.backend.finish(&rig.name(job), 7);
    rig.tick().await;
    let done = waiter.await.unwrap();
    assert!(done.terminal);
    assert_eq!(done.job.attempt.outcome.unwrap().command_exit_code, Some(7));
}

#[tokio::test]
async fn a_second_coordinator_is_refused() {
    let rig = rig();
    let refused = Coordinator::open(
        rig.coordinator.config().as_ref().clone(),
        None,
        rig.backend.clone(),
        rig.clock.clone(),
    );
    assert_eq!(refused.err().unwrap().code, ErrorCode::InvalidState);

    // Same pool name, another state directory.
    let locks = rig.dir.path().join("locks");
    let mut config = config(&rig.dir.path().join("one"));
    let _first = Coordinator::open(
        config.clone(),
        Some(&locks),
        rig.backend.clone(),
        rig.clock.clone(),
    )
    .unwrap();
    config.server.state_dir = rig.dir.path().join("two");
    let second = Coordinator::open(
        config.clone(),
        Some(&locks),
        rig.backend.clone(),
        rig.clock.clone(),
    );
    assert_eq!(second.err().unwrap().code, ErrorCode::InvalidState);

    // A state directory stays with its pool.
    let mut renamed = rig.coordinator.config().as_ref().clone();
    let (backend, clock) = (rig.backend.clone(), rig.clock.clone());
    drop(rig.coordinator);
    renamed.pool.name = "other".into();
    let wrong = Coordinator::open(renamed, None, backend, clock);
    assert_eq!(wrong.err().unwrap().code, ErrorCode::InvalidConfig);
}

#[tokio::test]
async fn an_unhealthy_backend_shows_and_nothing_runs_anywhere() {
    let rig = rig();
    rig.tick().await;
    assert!(rig.coordinator.health().backend_healthy);
    assert_eq!(rig.coordinator.workers().await.workers.len(), 1);
    rig.backend.set_unavailable(true);
    let job = rig.submit("a", 1);
    rig.tick().await;
    let health = rig.coordinator.health();
    assert!(!health.backend_healthy);
    assert!(health.backend_error.unwrap().contains("unavailable"));
    let workers = rig.coordinator.workers().await;
    assert!(!workers.backend_healthy);
    assert_eq!(
        workers.workers.len(),
        1,
        "the last list is kept, marked stale"
    );
    assert_eq!(rig.state(job), JobState::Queued);
    assert_eq!(rig.backend.creates(), 0);
}

#[tokio::test]
async fn cancel_waits_for_the_manager_to_confirm() {
    let rig = rig();
    let queued = rig.submit("q", 1);
    assert_eq!(
        rig.coordinator.cancel(&alice(), queued).unwrap().state,
        JobState::Cancelled
    );
    let job = rig.submit("a", 1);
    rig.tick().await;
    rig.tick().await;
    rig.backend.set_unavailable(true);
    assert_eq!(
        rig.coordinator.cancel(&alice(), job).unwrap().state,
        JobState::CancelRequested
    );
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::CancelRequested);
    rig.backend.set_unavailable(false);
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Cancelled);
    assert!(rig.backend.list_owned().await.unwrap().is_empty());
    assert_eq!(rig.backend.creates(), 1);

    // A command that finished before the stop arrived keeps its result.
    let late = rig.submit("b", 1);
    rig.tick().await;
    rig.backend.finish(&rig.name(late), 0);
    rig.coordinator.cancel(&alice(), late).unwrap();
    rig.tick().await;
    assert_eq!(rig.state(late), JobState::Succeeded);
}

#[tokio::test]
async fn deadlines_follow_the_clock() {
    let rig = rig();
    let running = rig.submit("a", 4);
    rig.tick().await;
    rig.tick().await;
    let mut waiting = request("b", 4);
    waiting.queue_timeout_seconds = Some(30);
    let waiting = rig.coordinator.submit(&alice(), &waiting).unwrap().job_id;
    rig.tick().await;
    rig.clock.advance(29_000);
    rig.tick().await;
    assert_eq!(rig.state(waiting), JobState::Queued);
    rig.clock.advance(2_000);
    rig.tick().await;
    assert_eq!(rig.state(waiting), JobState::TimedOut);
    let outcome = rig
        .coordinator
        .status(&alice(), waiting)
        .unwrap()
        .attempt
        .outcome
        .unwrap();
    assert_eq!(outcome.error_code, Some(ErrorCode::QueueTimeout));
    rig.clock.advance(600_000);
    rig.tick().await;
    assert_eq!(rig.state(running), JobState::TimedOut);
    assert!(rig.backend.list_owned().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_job_no_worker_could_hold_is_unschedulable_not_pending() {
    let rig = rig();
    let job = rig.submit("big", 16);
    rig.tick().await;
    let status = rig.coordinator.status(&alice(), job).unwrap();
    assert_eq!(status.state, JobState::Unschedulable);
    assert!(status.reason.unwrap().contains("16 CPUs"));
    assert_eq!(rig.backend.creates(), 0);
}

#[tokio::test]
async fn oom_and_lost_workers_are_reported_as_such() {
    let rig = rig();
    let oom = rig.submit("a", 1);
    let lost = rig.submit("b", 1);
    rig.tick().await;
    rig.tick().await;
    rig.backend
        .set_task(&rig.name(oom), TaskState::Failed, Some(true));
    rig.backend
        .set_task(&rig.name(lost), TaskState::Orphaned, None);
    rig.tick().await;
    let outcome = rig
        .coordinator
        .status(&alice(), oom)
        .unwrap()
        .attempt
        .outcome
        .unwrap();
    assert_eq!(
        (outcome.outcome, outcome.oom),
        (OutcomeKind::CommandFailed, OomEvidence::Proven)
    );
    assert_eq!(rig.state(lost), JobState::OutcomeUnknown);
    assert_eq!(rig.backend.creates(), 2);
}

#[tokio::test]
async fn output_past_the_log_limit_is_cut_and_says_so() {
    let rig = rig_with(|c| c.limits.max_log_per_job = "8B".into());
    let job = rig.submit("a", 1);
    rig.tick().await;
    for line in ["1234\n", "5678\n", "more\n"] {
        rig.backend.push_log(&rig.name(job), line);
    }
    rig.backend.finish(&rig.name(job), 0);
    rig.tick().await;
    let page = rig.coordinator.logs(&alice(), job, 0, 1024).await.unwrap();
    assert_eq!(page.chunks.len(), 1);
    assert!(page.truncated && page.eof);
}

const ALICE: &str = "alice-token-0123456789";
const BOB: &str = "bob-token-0123456789ab";

/// Serves the rig on a loopback port and connects a client with `token`.
async fn serve(
    rig: &Rig,
    tls_ca: Option<&std::path::Path>,
) -> (std::net::SocketAddr, impl Fn(&str) -> HttpClient) {
    let path = rig.dir.path().join("tokens.json");
    let tokens = serde_json::json!({"tokens": [
        {"principal": "alice", "token": ALICE},
        {"principal": "bob", "token": BOB},
    ]});
    std::fs::write(&path, tokens.to_string()).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(server::serve(
        rig.coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let dir = rig.dir.path().to_path_buf();
    let ca = tls_ca.map(std::path::Path::to_path_buf);
    let connect = move |token: &str| {
        let file = dir.join(format!("{token}.token"));
        std::fs::write(&file, token).unwrap();
        let mut config = DepotConfig::default();
        let scheme = if ca.is_some() { "https" } else { "http" };
        config.client.url = format!("{scheme}://localhost:{}", address.port());
        config.client.token_file = Some(file);
        config.client.ca_file = ca.clone();
        HttpClient::connect(&config).unwrap()
    };
    (address, connect)
}

#[tokio::test]
async fn the_http_api_authenticates_and_carries_the_contract() {
    let rig = rig();
    let (_, connect) = serve(&rig, None).await;
    let stranger = connect("not-a-token-0123456789");
    assert_eq!(
        stranger.workers().await.unwrap_err().code,
        ErrorCode::Unauthenticated
    );

    let (alice, bob) = (connect(ALICE), connect(BOB));
    let mut request = request("http", 1);
    request.project = Some("a & b=c".into());
    let job = alice.submit(&request).await.unwrap().job_id;
    assert!(alice.submit(&request).await.unwrap().deduplicated);
    let query = ListQuery {
        project: request.project.clone(),
        state: Some(JobState::Queued),
        ..Default::default()
    };
    assert_eq!(alice.list(&query).await.unwrap().jobs[0].id, job);
    let denied = bob.status(job).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    assert!(denied.correlation_id.is_some());
    assert_eq!(
        bob.cancel(job).await.unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    assert_eq!(
        bob.artifacts(job).await.unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    assert!(!alice.wait(job, 1).await.unwrap().terminal);
    rig.tick().await;
    rig.backend.push_log(&rig.name(job), "hello\n");
    assert_eq!(
        alice.logs(job, 0, 100).await.unwrap().chunks[0].data,
        "hello\n"
    );
    assert_eq!(alice.workers().await.unwrap().workers[0].id, "w1");
    assert_eq!(
        alice.cancel(job).await.unwrap().state,
        JobState::CancelRequested
    );
    rig.tick().await;
    assert!(alice.wait(job, 1_000).await.unwrap().terminal);
    assert_eq!(alice.retry(job, false).await.unwrap().attempt_number, 2);
    assert!(alice.artifacts(job).await.unwrap().artifacts.is_empty());
    assert_eq!(
        alice.status(JobId::new()).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn staging_is_bounded_addressed_by_digest_and_required() {
    let rig = rig_with(|c| c.limits.max_snapshot = "64KiB".into());
    let (_, connect) = serve(&rig, None).await;
    let alice = connect(ALICE);
    // A real snapshot: the coordinator reads every byte before it keeps one.
    let source = rig.dir.path().join("source");
    std::fs::create_dir_all(source.join("src")).unwrap();
    std::fs::write(source.join("src/lib.rs"), "abc").unwrap();
    let archive = rig.dir.path().join("archive");
    let good = pack(&source, &archive, &PackOptions::default())
        .unwrap()
        .manifest;
    let manifest = |size| {
        LuggageManifest::new(vec![ManifestEntry {
            path: "src/lib.rs".into(),
            kind: EntryKind::File {
                size,
                sha256: "0".repeat(64),
                executable: false,
            },
        }])
    };

    let mut wants = request("s", 1);
    wants.snapshot = Some(good.digest());
    assert_eq!(
        alice.submit(&wants).await.unwrap_err().code,
        ErrorCode::SnapshotInvalid
    );
    // The right shape with the wrong content is not kept, so no job can name it.
    let corrupt = alice.stage(&manifest(3), &archive).await.unwrap_err();
    assert_eq!(corrupt.code, ErrorCode::SnapshotInvalid, "{corrupt:?}");
    assert!(!rig.coordinator.has_snapshot(&manifest(3).digest()).unwrap());
    let mut broken = request("broken", 1);
    broken.snapshot = Some(manifest(3).digest());
    assert_eq!(
        alice.submit(&broken).await.unwrap_err().code,
        ErrorCode::SnapshotInvalid
    );
    assert!(alice
        .list(&ListQuery::default())
        .await
        .unwrap()
        .jobs
        .is_empty());

    assert!(!alice.stage(&good, &archive).await.unwrap().already_present);
    assert!(alice.stage(&good, &archive).await.unwrap().already_present);
    alice.submit(&wants).await.unwrap();

    // Too big once unpacked, then too big on the wire.
    let unpacked = alice.stage(&manifest(1 << 20), &archive).await.unwrap_err();
    assert_eq!(unpacked.code, ErrorCode::PayloadTooLarge);
    std::fs::write(&archive, vec![7u8; 200_000]).unwrap();
    let wire = alice.stage(&manifest(4), &archive).await.unwrap_err();
    assert!(
        matches!(
            wire.code,
            ErrorCode::PayloadTooLarge | ErrorCode::CoordinatorUnavailable
        ),
        "{wire:?}"
    );
    assert!(!rig.coordinator.has_snapshot(&manifest(4).digest()).unwrap());
    let staging = rig.coordinator.staging_dir();
    assert_eq!(
        std::fs::read_dir(staging).unwrap().count(),
        0,
        "no leftovers"
    );
}

#[tokio::test]
async fn a_certificate_in_the_config_makes_the_listener_tls() {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let pems = tempfile::tempdir().unwrap();
    let (cert, key) = (pems.path().join("cert.pem"), pems.path().join("key.pem"));
    std::fs::write(&cert, certified.cert.pem()).unwrap();
    std::fs::write(&key, certified.key_pair.serialize_pem()).unwrap();
    let rig = rig_with(|c| {
        c.server.tls_cert = Some(cert.clone());
        c.server.tls_key = Some(key.clone());
    });
    let (address, connect) = serve(&rig, Some(&cert)).await;
    assert_eq!(connect(ALICE).workers().await.unwrap().workers.len(), 1);
    // Plain HTTP gets nowhere.
    let plain = reqwest::get(format!("http://{address}/v1/health")).await;
    assert!(plain.is_err(), "{plain:?}");
}

#[test]
fn tokens_are_private_and_made_on_first_start() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = Tokens::load_or_create(dir.path()).unwrap();
    let client = std::fs::read_to_string(dir.path().join("client.token")).unwrap();
    let local = tokens.check(Some(&format!("Bearer {client}"))).unwrap();
    assert_eq!((local.name.as_str(), local.operator), ("local", true));
    assert_eq!(
        tokens.check(Some("Bearer nope")).unwrap_err().code,
        ErrorCode::Unauthenticated
    );
    assert_eq!(
        tokens.check(None).unwrap_err().code,
        ErrorCode::Unauthenticated
    );
    let file = dir.path().join("tokens.json");
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    assert_eq!(
        Tokens::load(&file).err().unwrap().code,
        ErrorCode::InvalidConfig
    );
    // A client never sends its token in the clear to another machine.
    let mut config = DepotConfig::default();
    config.client.url = "http://10.0.0.2:8787".into();
    assert_eq!(
        HttpClient::connect(&config).err().unwrap().code,
        ErrorCode::InvalidConfig
    );
}
