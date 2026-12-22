//! #413: the Swarm backend against canned Docker API answers.

#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex, MutexGuard};

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::swarm::SwarmBackend;
use busfactory_devq_core::backend::{
    Backend, BackendErrorKind, PendingReason, SecretMount, ServiceSpec, TaskState,
};
use busfactory_devq_core::clock::SystemClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::report::LogStream;
use busfactory_devq_core::{
    AttemptId, Availability, ErrorCode, JobId, JobRequest, JobState, Platform, ResourceRequest,
};
use docker_api::{node, service, task, Api, Shared};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

async fn rig() -> (SwarmBackend, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "devq.enabled=true");
    (backend, api)
}

fn lock(api: &Shared) -> MutexGuard<'_, Api> {
    api.lock().unwrap()
}

fn spec() -> ServiceSpec {
    ServiceSpec {
        pool: "local".into(),
        job_id: JobId::new(),
        attempt_id: AttemptId::new(),
        attempt_number: 1,
        image: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
        command: vec!["cargo".into(), "test".into(), "a b;c".into()],
        env: [("RUST_BACKTRACE".to_string(), "1".to_string())].into(),
        resources: ResourceRequest {
            nano_cpus: 2_500_000_000,
            memory_bytes: 4 * GIB,
        },
        pids_limit: 512,
        platform: Platform::default(),
        constraints: vec!["node.labels.devq.enabled==true".into()],
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    }
}

fn ours(name: &str) -> Value {
    service(name, json!({"devq.managed": "true", "devq.pool": "local"}))
}

fn foreign(name: &str) -> Value {
    service(
        name,
        json!({"devq.managed": "true", "devq.pool": "somebody-else"}),
    )
}

/// Puts one service and its task in the manager.
fn running(api: &Shared, name: &str, state: &str, node: &str, err: &str) {
    let s = ours(name);
    let t = task(&s, state, node, err);
    let mut api = lock(api);
    api.services = vec![s];
    api.tasks = vec![t];
}

#[tokio::test]
async fn create_sends_one_capped_job_with_no_restart_and_no_swap() {
    let (backend, api) = rig().await;
    let mut spec = spec();
    spec.secrets = vec![SecretMount {
        secret: "devq-token-1".into(),
        target: "devq-token".into(),
        data: None,
    }];
    lock(&api).secrets = vec![
        json!({"ID": "wrong", "Spec": {"Name": "devq-token-10"}}),
        json!({"ID": "right", "Spec": {"Name": "devq-token-1"}}),
    ];
    backend.create(&spec).await.unwrap();

    let sent = lock(&api).created.remove(0);
    assert_eq!(sent["Name"], spec.name());
    assert_eq!(
        sent["Mode"]["ReplicatedJob"],
        json!({"MaxConcurrent": 1, "TotalCompletions": 1})
    );
    assert_eq!(sent["Labels"]["devq.managed"], "true");
    assert_eq!(sent["Labels"]["devq.pool"], "local");
    assert_eq!(sent["Labels"]["devq.attempt"], spec.attempt_id.to_string());
    let template = &sent["TaskTemplate"];
    assert_eq!(template["RestartPolicy"]["Condition"], "none");
    let container = &template["ContainerSpec"];
    assert_eq!(container["Image"], spec.image);
    assert_eq!(container["Command"], json!(["cargo", "test", "a b;c"]));
    assert_eq!(container["Env"], json!(["RUST_BACKTRACE=1"]));
    assert_eq!(container["Init"], true);
    assert_eq!(container["Privileges"]["NoNewPrivileges"], true);
    assert_eq!(container["Labels"]["devq.service"], spec.name());
    assert_eq!(container["Secrets"][0]["SecretID"], "right");
    // The runner image's user owns the file and nobody else in the container reads it (#424).
    assert_eq!(
        container["Secrets"][0]["File"],
        json!({"Name": "devq-token", "UID": "10001", "GID": "10001", "Mode": 0o400})
    );
    let resources = &template["Resources"];
    assert_eq!(
        resources["Limits"],
        json!({"NanoCPUs": 2_500_000_000u64, "MemoryBytes": 4 * GIB, "Pids": 512})
    );
    assert_eq!(
        resources["Reservations"],
        json!({"NanoCPUs": 2_500_000_000u64, "MemoryBytes": 4 * GIB})
    );
    assert_eq!(resources["SwapBytes"], 0);
    assert_eq!(
        template["Placement"]["Constraints"],
        json!(["node.labels.devq.enabled==true"])
    );
    assert_eq!(
        template["Placement"]["Platforms"],
        json!([{"Architecture": "x86_64", "OS": "linux"}])
    );
}

#[tokio::test]
async fn create_refuses_what_it_should_not_send() {
    let (backend, api) = rig().await;
    let mut unpinned = spec();
    unpinned.image = "registry.local/devq-rust:latest".into();
    let mut other_pool = spec();
    other_pool.pool = "somebody-else".into();
    let mut no_secret = spec();
    no_secret.secrets = vec![SecretMount {
        secret: "absent".into(),
        target: "devq-token".into(),
        data: None,
    }];
    for refused in [unpinned, other_pool, no_secret] {
        let error = backend.create(&refused).await.unwrap_err();
        assert_eq!(error.kind, BackendErrorKind::Rejected, "{error}");
    }
    assert!(lock(&api).created.is_empty());
}

#[tokio::test]
async fn a_failed_create_is_unknown_unless_the_engine_says_otherwise() {
    let (backend, api) = rig().await;
    let spec = spec();
    // The lab's case: the answer was an error and the service existed and ran.
    lock(&api).fail_create = Some((500, "rpc error: code = DeadlineExceeded", true));
    let error = backend.create(&spec).await.unwrap_err();
    assert_eq!(error.kind, BackendErrorKind::Ambiguous);
    assert!(backend.inspect(&spec.name()).await.unwrap().is_some());

    let again = backend.create(&spec).await.unwrap_err();
    assert_eq!(again.kind, BackendErrorKind::AlreadyExists);
    assert_eq!(lock(&api).services.len(), 1);

    lock(&api).services = vec![foreign(&spec.name())];
    let taken = backend.create(&spec).await.unwrap_err();
    assert_eq!(taken.kind, BackendErrorKind::NotOwned);

    lock(&api).services.clear();
    lock(&api).fail_create = Some((400, "invalid mount", false));
    let invalid = backend.create(&spec).await.unwrap_err();
    assert_eq!(invalid.kind, BackendErrorKind::Rejected);
}

#[tokio::test]
async fn task_records_map_to_states_without_inventing_exit_codes() {
    use PendingReason as P;
    use TaskState as T;
    let (backend, api) = rig().await;
    let cases: &[(&str, &str, &str, T, Option<i32>)] = &[
        (
            "pending",
            "",
            "no suitable node (insufficient resources on 2 nodes)",
            T::Pending(P::InsufficientResources),
            None,
        ),
        (
            "pending",
            "",
            "no suitable node (scheduling constraints not satisfied on 2 nodes)",
            T::Pending(P::NoSuitableNode),
            None,
        ),
        ("new", "", "", T::Pending(P::Other), None),
        ("preparing", "n1", "", T::Starting, None),
        // The record says exit code 0 here, which means nothing yet.
        ("running", "n1", "", T::Running, None),
        ("complete", "n1", "", T::Complete, Some(0)),
        (
            "failed",
            "n1",
            "task: non-zero exit (4)",
            T::Failed,
            Some(4),
        ),
        (
            "failed",
            "n1",
            "task: non-zero exit (137)",
            T::Failed,
            Some(137),
        ),
        // Worker restart: failed, exit code 0, and the command never reported an end.
        ("failed", "n1", "No such container: abc", T::Rejected, None),
        (
            "rejected",
            "n1",
            "failed to resolve reference: not found",
            T::Rejected,
            None,
        ),
        ("shutdown", "n1", "", T::Shutdown, None),
        ("orphaned", "n1", "", T::Orphaned, None),
    ];
    for &(state, node, err, want, code) in cases {
        running(&api, "devq-local-x-a1", state, node, err);
        let seen = backend.inspect("devq-local-x-a1").await.unwrap().unwrap();
        assert_eq!((seen.task, seen.exit_code), (want, code), "{state} {err}");
        assert_eq!(
            seen.worker_id.as_deref(),
            (!node.is_empty()).then_some(node)
        );
        assert_eq!(seen.message.as_deref(), (!err.is_empty()).then_some(err));
    }

    lock(&api).tasks.clear();
    let unmade = backend.inspect("devq-local-x-a1").await.unwrap().unwrap();
    assert_eq!(unmade.task, T::Pending(P::Other));
    assert!(backend.inspect("devq-local-y-a1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_task_on_a_silent_worker_is_not_reported_as_running() {
    let (backend, api) = rig().await;
    running(&api, "devq-local-x-a1", "running", "n1", "");
    lock(&api).nodes[0]["Status"]["State"] = json!("down");
    let seen = backend.inspect("devq-local-x-a1").await.unwrap().unwrap();
    assert_eq!(seen.task, TaskState::Orphaned);
    assert_eq!(seen.exit_code, None);
    assert_eq!(
        backend.list_owned().await.unwrap()[0].task,
        TaskState::Orphaned
    );

    // What a worker reported before it went quiet still stands.
    running(&api, "devq-local-x-a1", "complete", "n1", "");
    let done = backend.inspect("devq-local-x-a1").await.unwrap().unwrap();
    assert_eq!(done.task, TaskState::Complete);
}

#[tokio::test]
async fn other_peoples_services_are_never_read_or_removed() {
    let (backend, api) = rig().await;
    let name = "devq-local-x-a1";
    {
        let mut api = lock(&api);
        api.services = vec![
            foreign(name),
            service("web", json!({})),
            ours("devq-local-y-a1"),
        ];
        api.logs = vec![(1, "secret\n".into())];
    }
    assert!(backend.inspect(name).await.unwrap().is_none());
    assert!(backend.inspect("web").await.unwrap().is_none());
    assert!(backend.logs(name, 1024).await.unwrap().is_empty());
    for other in [name, "web"] {
        let error = backend.remove(other).await.unwrap_err();
        assert_eq!(error.kind, BackendErrorKind::NotOwned);
    }
    let owned: Vec<String> = backend
        .list_owned()
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(owned, ["devq-local-y-a1"]);
    let calls = lock(&api).calls.clone();
    assert!(!calls.iter().any(|c| c.starts_with("DELETE")), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains("/update")), "{calls:?}");
}

#[tokio::test]
async fn removal_is_not_confirmed_while_the_task_record_is_there() {
    let (backend, api) = rig().await;
    let name = "devq-local-x-a1";
    running(&api, name, "running", "n1", "");
    lock(&api).keep_tasks_on_delete = true;

    let error = backend.remove(name).await.unwrap_err();
    assert_eq!(error.kind, BackendErrorKind::Ambiguous, "{error}");
    // The record can read as failed from the kill; that is not the command's result.
    lock(&api).tasks[0]["Status"] = json!({"State": "failed", "Err": "task: non-zero exit (143)"});
    let seen = backend.inspect(name).await.unwrap().unwrap();
    assert_eq!((seen.task, seen.exit_code), (TaskState::Running, None));
    assert!(backend.list_owned().await.unwrap().is_empty());

    lock(&api).tasks.clear();
    backend.remove(name).await.unwrap();
    assert!(backend.inspect(name).await.unwrap().is_none());
    // Removing what is not there succeeds.
    backend.remove(name).await.unwrap();
}

#[tokio::test]
async fn a_stop_on_a_silent_worker_stays_unconfirmed_until_it_answers() {
    let (backend, api) = rig().await;
    let name = "devq-local-x-a1";
    running(&api, name, "running", "n1", "");
    lock(&api).nodes[0]["Status"]["State"] = json!("down");

    // The record goes, the worker has still not said that anything stopped.
    for _ in 0..2 {
        let error = backend.remove(name).await.unwrap_err();
        assert_eq!(error.kind, BackendErrorKind::Ambiguous, "{error}");
    }
    lock(&api).nodes[0]["Status"]["State"] = json!("ready");
    backend.remove(name).await.unwrap();
}

#[tokio::test]
async fn workers_show_capacity_less_the_guard_and_who_may_take_jobs() {
    let (backend, api) = rig().await;
    {
        let mut api = lock(&api);
        let mut old = node("old-engine", 4, 8);
        old["Description"]["Engine"]["EngineVersion"] = json!("26.1.5");
        let mut unlabelled = node("unlabelled", 4, 8);
        unlabelled["Spec"]["Labels"] = json!({});
        let mut drained = node("drained", 4, 8);
        drained["Spec"]["Availability"] = json!("drain");
        let mut down = node("down", 4, 8);
        down["Status"]["State"] = json!("down");
        api.nodes = vec![node("n1", 4, 8), old, unlabelled, drained, down];

        let guard = service("guard", json!({"devq.guard": "true"}));
        let job = ours("devq-local-x-a1");
        let done = ours("devq-local-y-a1");
        api.tasks = vec![
            task(&guard, "running", "n1", ""),
            task(&job, "running", "n1", ""),
            task(&done, "complete", "n1", ""),
        ];
        api.services = vec![guard, job, done];
    }
    let workers = backend.workers().await.unwrap();
    let by = |id: &str| workers.iter().find(|w| w.id == id).unwrap();
    // Each task reserves 1 CPU and 1 GiB: the guard comes off the total, the job is reserved.
    assert_eq!(
        by("n1").total,
        ResourceRequest {
            nano_cpus: 3_000_000_000,
            memory_bytes: 7 * GIB
        }
    );
    assert_eq!(
        by("n1").reserved,
        Some(ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB
        })
    );
    assert!(by("n1").eligible);
    assert_eq!(by("n1").availability, Availability::Ready);
    assert!(!by("old-engine").eligible);
    assert!(!by("unlabelled").eligible);
    assert_eq!(by("drained").availability, Availability::Draining);
    assert_eq!(by("down").availability, Availability::Down);
}

#[tokio::test]
async fn logs_keep_their_stream_and_stop_at_the_limit() {
    let (backend, api) = rig().await;
    running(&api, "devq-local-x-a1", "complete", "n1", "");
    lock(&api).logs = vec![
        (1, "one\n".into()),
        (2, "two\n".into()),
        (1, "three\n".into()),
    ];
    let all = backend.logs("devq-local-x-a1", 1024).await.unwrap();
    let got: Vec<(u64, LogStream, &str)> = all
        .iter()
        .map(|c| (c.seq, c.stream, c.data.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (1, LogStream::Stdout, "one\n"),
            (2, LogStream::Stderr, "two\n"),
            (3, LogStream::Stdout, "three\n"),
        ]
    );
    assert_eq!(backend.logs("devq-local-x-a1", 8).await.unwrap().len(), 2);
}

#[tokio::test]
async fn health_needs_a_reachable_swarm_manager() {
    let (backend, api) = rig().await;
    assert!(backend.health().await.unwrap().contains("29.10.1"));
    lock(&api).swarm_active = false;
    let error = backend.health().await.unwrap_err();
    assert_eq!(error.kind, BackendErrorKind::Unavailable);

    // A port nothing listens on.
    let gone = SwarmBackend::new(
        Some("tcp://127.0.0.1:1".into()),
        "local",
        "devq.enabled=true",
    );
    for kind in [
        gone.health().await.unwrap_err().kind,
        gone.create(&spec()).await.unwrap_err().kind,
        gone.remove("devq-local-x-a1").await.unwrap_err().kind,
    ] {
        assert_eq!(kind, BackendErrorKind::Unavailable);
    }
}

/// A coordinator on the canned manager, its state in `dir`.
async fn coordinated(dir: &std::path::Path, address: &str) -> Arc<Coordinator> {
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.to_path_buf();
    config.limits.prepull_images = false;
    config.images.insert(
        "rust".into(),
        Image {
            reference: spec().image,
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let backend = SwarmBackend::new(Some(address.to_string()), "local", "devq.enabled=true");
    Coordinator::open(config, None, Arc::new(backend), Arc::new(SystemClock)).unwrap()
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn request() -> JobRequest {
    serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

/// Lets the manager's orchestrator make the task of the one service there is.
fn schedule(api: &Shared, state: &str) {
    let mut api = lock(api);
    let t = task(&api.services[0], state, "n1", "");
    api.tasks = vec![t];
}

#[tokio::test]
async fn a_lost_create_response_and_a_restart_make_one_service_and_history_stays() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        fail_create: Some((500, "rpc error: code = DeadlineExceeded", true)),
        logs: vec![(1, "ok\n".into())],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let first = coordinated(dir.path(), &address).await;
    let job = first.submit(&alice(), &request()).unwrap().job_id;
    first.reconcile().await.unwrap();
    drop(first);

    let second = coordinated(dir.path(), &address).await;
    schedule(&api, "running");
    second.reconcile().await.unwrap();
    let seen = second.status(&alice(), job).unwrap();
    assert_eq!(seen.state, JobState::Running);
    assert_eq!(seen.attempt.worker_id.as_deref(), Some("n1"));

    schedule(&api, "complete");
    second.reconcile().await.unwrap();
    assert!(lock(&api).services.is_empty());
    assert_eq!(lock(&api).created.len(), 1);
    drop(second);

    let third = coordinated(dir.path(), &address).await;
    assert_eq!(
        third.status(&alice(), job).unwrap().state,
        JobState::Succeeded
    );
    let page = third.logs(&alice(), job, 0, 1024).await.unwrap();
    assert_eq!(page.chunks[0].data, "ok\n");
}

#[tokio::test]
async fn a_cancel_stays_requested_until_the_task_record_is_gone() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinated(dir.path(), &address).await;
    let job = coordinator.submit(&alice(), &request()).unwrap().job_id;
    coordinator.reconcile().await.unwrap();
    schedule(&api, "running");
    coordinator.reconcile().await.unwrap();

    coordinator.cancel(&alice(), job).unwrap();
    let state = |c: &Coordinator| c.status(&alice(), job).unwrap().state;
    for _ in 0..2 {
        coordinator.reconcile().await.unwrap();
        assert_eq!(state(&coordinator), JobState::CancelRequested);
    }
    lock(&api).tasks.clear();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    coordinator.reconcile().await.unwrap();
    assert_eq!(state(&coordinator), JobState::Cancelled);
}

#[tokio::test]
async fn a_pull_that_never_ends_is_stopped_at_the_queue_deadline() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinated(dir.path(), &address).await;
    let mut wanted = request();
    wanted.queue_timeout_seconds = Some(1);
    let job = coordinator.submit(&alice(), &wanted).unwrap().job_id;
    coordinator.reconcile().await.unwrap();
    // A registry that drops packets: the task sits in `preparing` for good.
    schedule(&api, "preparing");
    coordinator.reconcile().await.unwrap();
    let status = |c: &Coordinator| c.status(&alice(), job).unwrap();
    assert_eq!(status(&coordinator).state, JobState::Starting);

    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    // The service goes at once, its task record does not: nothing is concluded, and the job
    // never reads as running.
    for record in ["preparing", "preparing", "shutdown"] {
        lock(&api).tasks[0]["Status"] = json!({"State": record});
        coordinator.reconcile().await.unwrap();
        assert_eq!(status(&coordinator).state, JobState::Starting, "{record}");
    }
    assert!(lock(&api).services.is_empty());

    lock(&api).tasks.clear();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    coordinator.reconcile().await.unwrap();
    let ended = status(&coordinator);
    assert_eq!(ended.state, JobState::TimedOut);
    assert_eq!(
        ended.attempt.outcome.unwrap().error_code,
        Some(ErrorCode::QueueTimeout)
    );
    assert_eq!(lock(&api).created.len(), 1);
}
