#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex, MutexGuard};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::clock::{Clock, FakeClock, SystemClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{
    Driver, DriverErrorKind, Launch, PendingReason, SecretMount, TaskState,
};
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::{
    Availability, ErrorCode, PassengerRequest, PassengerState, Platform, ResourceRequest, TicketId,
    TripId,
};
use docker_api::{bus, service, task, Api, Shared};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

async fn rig() -> (SwarmDriver, Shared) {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    (backend, api)
}

fn lock(api: &Shared) -> MutexGuard<'_, Api> {
    api.lock().unwrap()
}

fn spec() -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["cargo".into(), "test".into(), "a b;c".into()],
        env: [("RUST_BACKTRACE".to_string(), "1".to_string())].into(),
        resources: ResourceRequest {
            nano_cpus: 2_500_000_000,
            memory_bytes: 4 * GIB,
        },
        pids_limit: 512,
        platform: Platform::default(),
        bus: None,
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    }
}

fn ours(name: &str) -> Value {
    service(
        name,
        json!({"depot.managed": "true", "depot.fleet": "local"}),
    )
}

fn foreign(name: &str) -> Value {
    service(
        name,
        json!({"depot.managed": "true", "depot.fleet": "somebody-else"}),
    )
}

fn running(api: &Shared, name: &str, state: &str, bus: &str, err: &str) {
    let s = ours(name);
    let t = task(&s, state, bus, err);
    let mut api = lock(api);
    api.services = vec![s];
    api.tasks = vec![t];
}

#[tokio::test]
async fn create_sends_one_capped_passenger_with_no_restart_and_no_swap() {
    let (backend, api) = rig().await;
    let mut spec = spec();
    spec.secrets = vec![SecretMount {
        secret: "depot-token-1".into(),
        target: "depot-token".into(),
        data: None,
    }];
    lock(&api).secrets = vec![
        json!({"ID": "wrong", "Spec": {"Name": "depot-token-10"}}),
        json!({"ID": "right", "Spec": {"Name": "depot-token-1"}}),
    ];
    backend.launch(&spec).await.unwrap();

    let sent = lock(&api).created.remove(0);
    assert_eq!(sent["Name"], spec.name());
    assert_eq!(
        sent["Mode"]["ReplicatedJob"],
        json!({"MaxConcurrent": 1, "TotalCompletions": 1})
    );
    assert_eq!(sent["Labels"]["depot.managed"], "true");
    assert_eq!(sent["Labels"]["depot.fleet"], "local");
    assert_eq!(sent["Labels"]["depot.trip"], spec.trip_id.to_string());
    let template = &sent["TaskTemplate"];
    assert_eq!(template["RestartPolicy"]["Condition"], "none");
    let container = &template["ContainerSpec"];
    assert_eq!(container["Image"], spec.image);
    assert_eq!(container["Command"], json!(["cargo", "test", "a b;c"]));
    assert_eq!(container["Env"], json!(["RUST_BACKTRACE=1"]));
    assert_eq!(container["Init"], true);
    assert_eq!(container["Privileges"]["NoNewPrivileges"], true);
    assert_eq!(container["Labels"]["depot.service"], spec.name());
    assert_eq!(container["Secrets"][0]["SecretID"], "right");
    assert_eq!(
        container["Secrets"][0]["File"],
        json!({"Name": "depot-token", "UID": "10001", "GID": "10001", "Mode": 0o400})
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
        json!(["node.labels.depot.enabled==true"])
    );
    assert_eq!(
        template["Placement"]["Platforms"],
        json!([{"Architecture": "x86_64", "OS": "linux"}])
    );
}

#[tokio::test]
async fn a_launch_pinned_to_a_bus_adds_the_node_id_after_the_bus_label_920() {
    for gpus in [0, 1] {
        let (backend, api) = rig().await;
        let mut pinned = spec();
        pinned.bus = Some("bus-7".into());
        pinned.gpus = gpus;
        backend.launch(&pinned).await.unwrap();
        let sent = lock(&api).created.remove(0);
        assert_eq!(
            sent["TaskTemplate"]["Placement"]["Constraints"],
            json!(["node.labels.depot.enabled==true", "node.id==bus-7"]),
            "gpus {gpus}"
        );
    }
}

#[tokio::test]
async fn create_refuses_what_it_should_not_send() {
    let (backend, api) = rig().await;
    let mut unpinned = spec();
    unpinned.image = "registry.local/depot-rust:latest".into();
    let mut other_fleet = spec();
    other_fleet.fleet = "somebody-else".into();
    let mut no_secret = spec();
    no_secret.secrets = vec![SecretMount {
        secret: "absent".into(),
        target: "depot-token".into(),
        data: None,
    }];
    for refused in [unpinned, other_fleet, no_secret] {
        let error = backend.launch(&refused).await.unwrap_err();
        assert_eq!(error.kind, DriverErrorKind::Rejected, "{error}");
    }
    assert!(lock(&api).created.is_empty());
}

#[tokio::test]
async fn a_failed_create_is_unknown_unless_the_engine_says_otherwise() {
    let (backend, api) = rig().await;
    let spec = spec();
    lock(&api).fail_create = Some((500, "rpc error: code = DeadlineExceeded", true));
    let error = backend.launch(&spec).await.unwrap_err();
    assert_eq!(error.kind, DriverErrorKind::Ambiguous);
    assert!(backend.inspect(&spec.name()).await.unwrap().is_some());

    let again = backend.launch(&spec).await.unwrap_err();
    assert_eq!(again.kind, DriverErrorKind::AlreadyExists);
    assert_eq!(lock(&api).services.len(), 1);

    lock(&api).services = vec![foreign(&spec.name())];
    let taken = backend.launch(&spec).await.unwrap_err();
    assert_eq!(taken.kind, DriverErrorKind::NotOwned);

    lock(&api).services.clear();
    lock(&api).fail_create = Some((400, "invalid mount", false));
    let invalid = backend.launch(&spec).await.unwrap_err();
    assert_eq!(invalid.kind, DriverErrorKind::Rejected);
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
            T::Pending(P::NoSuitableBus),
            None,
        ),
        ("new", "", "", T::Pending(P::Other), None),
        ("preparing", "n1", "", T::Starting, None),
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
    for &(state, bus, err, want, code) in cases {
        running(&api, "depot-local-x-a1", state, bus, err);
        let seen = backend.inspect("depot-local-x-a1").await.unwrap().unwrap();
        assert_eq!((seen.task, seen.exit_code), (want, code), "{state} {err}");
        assert_eq!(seen.bus_id.as_deref(), (!bus.is_empty()).then_some(bus));
        assert_eq!(seen.message.as_deref(), (!err.is_empty()).then_some(err));
    }

    lock(&api).tasks.clear();
    let unmade = backend.inspect("depot-local-x-a1").await.unwrap().unwrap();
    assert_eq!(unmade.task, T::Pending(P::Other));
    assert!(backend.inspect("depot-local-y-a1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_task_on_a_silent_bus_is_not_reported_as_running() {
    let (backend, api) = rig().await;
    running(&api, "depot-local-x-a1", "running", "n1", "");
    lock(&api).buses[0]["Status"]["State"] = json!("down");
    let seen = backend.inspect("depot-local-x-a1").await.unwrap().unwrap();
    assert_eq!(seen.task, TaskState::Orphaned);
    assert_eq!(seen.exit_code, None);
    assert_eq!(
        backend.list_owned().await.unwrap()[0].task,
        TaskState::Orphaned
    );

    running(&api, "depot-local-x-a1", "complete", "n1", "");
    let done = backend.inspect("depot-local-x-a1").await.unwrap().unwrap();
    assert_eq!(done.task, TaskState::Complete);
}

#[tokio::test]
async fn other_peoples_services_are_never_read_or_removed() {
    let (backend, api) = rig().await;
    let name = "depot-local-x-a1";
    {
        let mut api = lock(&api);
        api.services = vec![
            foreign(name),
            service("web", json!({})),
            ours("depot-local-y-a1"),
        ];
        api.logs = vec![(1, "secret\n".into())];
    }
    assert!(backend.inspect(name).await.unwrap().is_none());
    assert!(backend.inspect("web").await.unwrap().is_none());
    assert!(backend
        .output(name, 0, 1024)
        .await
        .unwrap()
        .chunks
        .is_empty());
    for other in [name, "web"] {
        let error = backend.stop(other).await.unwrap_err();
        assert_eq!(error.kind, DriverErrorKind::NotOwned);
    }
    let owned: Vec<String> = backend
        .list_owned()
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(owned, ["depot-local-y-a1"]);
    let calls = lock(&api).calls.clone();
    assert!(!calls.iter().any(|c| c.starts_with("DELETE")), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains("/update")), "{calls:?}");
}

#[tokio::test]
async fn removal_is_not_confirmed_while_the_task_record_is_there() {
    let (backend, api) = rig().await;
    let name = "depot-local-x-a1";
    running(&api, name, "running", "n1", "");
    lock(&api).keep_tasks_on_delete = true;

    let error = backend.stop(name).await.unwrap_err();
    assert_eq!(error.kind, DriverErrorKind::Ambiguous, "{error}");
    lock(&api).tasks[0]["Status"] = json!({"State": "failed", "Err": "task: non-zero exit (143)"});
    let seen = backend.inspect(name).await.unwrap().unwrap();
    assert_eq!((seen.task, seen.exit_code), (TaskState::Running, None));
    assert!(backend.list_owned().await.unwrap().is_empty());

    lock(&api).tasks.clear();
    backend.stop(name).await.unwrap();
    assert!(backend.inspect(name).await.unwrap().is_none());
    backend.stop(name).await.unwrap();
}

#[tokio::test]
async fn a_stop_on_a_silent_bus_stays_unconfirmed_until_it_answers() {
    let (backend, api) = rig().await;
    let name = "depot-local-x-a1";
    running(&api, name, "running", "n1", "");
    lock(&api).buses[0]["Status"]["State"] = json!("down");

    for _ in 0..2 {
        let error = backend.stop(name).await.unwrap_err();
        assert_eq!(error.kind, DriverErrorKind::Ambiguous, "{error}");
    }
    lock(&api).buses[0]["Status"]["State"] = json!("ready");
    backend.stop(name).await.unwrap();
}

#[tokio::test]
async fn buses_show_capacity_less_the_guard_and_who_may_take_passengers() {
    let (backend, api) = rig().await;
    {
        let mut api = lock(&api);
        let mut old = bus("old-engine", 4, 8);
        old["Description"]["Engine"]["EngineVersion"] = json!("26.1.5");
        let mut unlabelled = bus("unlabelled", 4, 8);
        unlabelled["Spec"]["Labels"] = json!({});
        let mut drained = bus("drained", 4, 8);
        drained["Spec"]["Availability"] = json!("drain");
        let mut down = bus("down", 4, 8);
        down["Status"]["State"] = json!("down");
        api.buses = vec![bus("n1", 4, 8), old, unlabelled, drained, down];

        let guard = service("guard", json!({"depot.guard": "true"}));
        let passenger = ours("depot-local-x-a1");
        let done = ours("depot-local-y-a1");
        api.tasks = vec![
            task(&guard, "running", "n1", ""),
            task(&passenger, "running", "n1", ""),
            task(&done, "complete", "n1", ""),
        ];
        api.services = vec![guard, passenger, done];
    }
    let buses = backend.buses().await.unwrap();
    let by = |id: &str| buses.iter().find(|w| w.id == id).unwrap();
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
    running(&api, "depot-local-x-a1", "complete", "n1", "");
    lock(&api).logs = vec![
        (1, "one\n".into()),
        (2, "two\n".into()),
        (1, "three\n".into()),
    ];
    let all = backend
        .output("depot-local-x-a1", 0, 1024)
        .await
        .unwrap()
        .chunks;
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
    let cut = backend.output("depot-local-x-a1", 0, 8).await.unwrap();
    assert_eq!(cut.chunks.len(), 2);
    assert!(cut.truncated);
}

#[tokio::test]
async fn an_error_frame_from_the_manager_ends_the_logs_instead_of_failing_the_read_672() {
    let (backend, api) = rig().await;
    running(&api, "depot-local-x-a1", "complete", "n1", "");
    lock(&api).logs = vec![
        (1, "requeued\n".into()),
        (
            3,
            "Error grabbing logs: rpc error: code = Unknown desc = warning: incomplete log stream. some logs could not be retrieved for the following reasons: bus n1 is not available".into(),
        ),
    ];
    let all = backend
        .output("depot-local-x-a1", 0, 1024)
        .await
        .unwrap()
        .chunks;
    let got: Vec<(LogStream, &str)> = all.iter().map(|c| (c.stream, c.data.as_str())).collect();
    assert_eq!(
        got,
        [
            (LogStream::Stdout, "requeued\n"),
            (
                LogStream::Stderr,
                "depot: the manager ended the output with an error, so the rest of it is lost\n"
            ),
        ]
    );
    let last = backend.tail("depot-local-x-a1", 64).await.unwrap();
    assert_eq!(last.len(), 2);
}

#[tokio::test]
async fn health_needs_a_reachable_swarm_manager() {
    let (backend, api) = rig().await;
    assert!(backend.health().await.unwrap().contains("29.10.1"));
    lock(&api).swarm_active = false;
    let error = backend.health().await.unwrap_err();
    assert_eq!(error.kind, DriverErrorKind::Unavailable);

    let gone = SwarmDriver::new(
        Some("tcp://127.0.0.1:1".into()),
        "local",
        "depot.enabled=true",
    );
    for kind in [
        gone.health().await.unwrap_err().kind,
        gone.launch(&spec()).await.unwrap_err().kind,
        gone.stop("depot-local-x-a1").await.unwrap_err().kind,
    ] {
        assert_eq!(kind, DriverErrorKind::Unavailable);
    }
}

async fn coordinated(
    dir: &std::path::Path,
    address: &str,
    clock: Arc<dyn Clock>,
) -> Arc<Coordinator> {
    let mut config = DepotConfig::default();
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
    let backend = SwarmDriver::new(Some(address.to_string()), "local", "depot.enabled=true");
    Coordinator::open(config, None, Arc::new(backend), clock).unwrap()
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn request() -> PassengerRequest {
    serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

fn schedule(api: &Shared, state: &str) {
    let mut api = lock(api);
    let t = task(&api.services[0], state, "n1", "");
    api.tasks = vec![t];
}

#[tokio::test]
async fn a_lost_create_response_and_a_restart_make_one_service_and_history_stays() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        fail_create: Some((500, "rpc error: code = DeadlineExceeded", true)),
        logs: vec![(1, "ok\n".into())],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let first = coordinated(dir.path(), &address, Arc::new(SystemClock)).await;
    let passenger = first.submit(&alice(), &request()).unwrap().ticket_id;
    first.reconcile().await.unwrap();
    drop(first);

    let second = coordinated(dir.path(), &address, Arc::new(SystemClock)).await;
    schedule(&api, "running");
    second.reconcile().await.unwrap();
    let seen = second.status(&alice(), passenger).unwrap();
    assert_eq!(seen.state, PassengerState::Running);
    assert_eq!(seen.trip.bus_id.as_deref(), Some("n1"));

    schedule(&api, "complete");
    second.reconcile().await.unwrap();
    assert!(lock(&api).services.is_empty());
    assert_eq!(lock(&api).created.len(), 1);
    drop(second);

    let third = coordinated(dir.path(), &address, Arc::new(SystemClock)).await;
    assert_eq!(
        third.status(&alice(), passenger).unwrap().state,
        PassengerState::Succeeded
    );
    let page = third.logs(&alice(), passenger, 0, 1024).await.unwrap();
    assert_eq!(page.chunks[0].data, "ok\n");
}

#[tokio::test]
async fn a_cancel_stays_requested_until_the_task_record_is_gone() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinated(dir.path(), &address, Arc::new(SystemClock)).await;
    let passenger = coordinator.submit(&alice(), &request()).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    schedule(&api, "running");
    coordinator.reconcile().await.unwrap();

    coordinator.cancel(&alice(), passenger).unwrap();
    let state = |c: &Coordinator| c.status(&alice(), passenger).unwrap().state;
    for _ in 0..2 {
        coordinator.reconcile().await.unwrap();
        assert_eq!(state(&coordinator), PassengerState::CancelRequested);
    }
    lock(&api).tasks.clear();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    coordinator.reconcile().await.unwrap();
    assert_eq!(state(&coordinator), PassengerState::Cancelled);
}

#[tokio::test]
async fn a_pull_that_never_ends_is_stopped_at_the_queue_deadline() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 4, 8)],
        keep_tasks_on_delete: true,
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let coordinator = coordinated(dir.path(), &address, clock.clone()).await;
    let mut wanted = request();
    wanted.queue_timeout_seconds = Some(1);
    let passenger = coordinator.submit(&alice(), &wanted).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    schedule(&api, "preparing");
    coordinator.reconcile().await.unwrap();
    let status = |c: &Coordinator| c.status(&alice(), passenger).unwrap();
    assert_eq!(status(&coordinator).state, PassengerState::Starting);

    clock.advance(1100);
    for record in ["preparing", "preparing", "shutdown"] {
        lock(&api).tasks[0]["Status"] = json!({"State": record});
        coordinator.reconcile().await.unwrap();
        assert_eq!(
            status(&coordinator).state,
            PassengerState::Starting,
            "{record}"
        );
    }
    assert!(lock(&api).services.is_empty());

    lock(&api).tasks.clear();
    clock.advance(1100);
    coordinator.reconcile().await.unwrap();
    let ended = status(&coordinator);
    assert_eq!(ended.state, PassengerState::TimedOut);
    assert_eq!(
        ended.trip.outcome.unwrap().error_code,
        Some(ErrorCode::QueueTimeout)
    );
    assert_eq!(lock(&api).created.len(), 1);
}
