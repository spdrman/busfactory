//! #413 against a real Swarm: the disposable two bus lab of #410. Ignored by default;
//! `tools/depot-lab/test-413.sh` builds this, brings the lab up and runs it next to the manager.

use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{
    Driver, DriverErrorKind, Launch, Observation, PendingReason, Pull, TaskState,
};
use busfactory_depot_core::{
    Arch, BusInfo, PassengerRequest, PassengerState, Platform, ResourceRequest, TicketId, TripId,
};
use serde_json::json;

const MIB: u64 = 1 << 20;
const WAIT: Duration = Duration::from_secs(240);

fn image() -> String {
    std::env::var("DEPOT_LAB_IMAGE").expect("DEPOT_LAB_IMAGE: run tools/depot-lab/test-413.sh")
}

fn platform() -> Platform {
    Platform {
        arch: match std::env::var("DEPOT_LAB_ARCH").as_deref() {
            Ok("arm64") => Arch::Arm64,
            _ => Arch::Amd64,
        },
    }
}

fn backend(fleet: &str) -> SwarmDriver {
    SwarmDriver::new(None, fleet, "depot.enabled=true")
}

fn spec(script: &str, nano_cpus: u64, memory_bytes: u64) -> Launch {
    Launch {
        fleet: "lab".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: image(),
        command: vec!["sh".into(), "-c".into(), script.into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus,
            memory_bytes,
        },
        pids_limit: 64,
        platform: platform(),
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

fn small(script: &str) -> Launch {
    spec(script, 500_000_000, 128 * MIB)
}

async fn until(
    backend: &SwarmDriver,
    name: &str,
    what: &str,
    ok: impl Fn(&Observation) -> bool,
) -> Observation {
    let start = Instant::now();
    loop {
        let seen = backend.inspect(name).await.unwrap().expect("the service");
        if ok(&seen) {
            println!("{what}: {seen:?}");
            return seen;
        }
        assert!(start.elapsed() < WAIT, "never {what}, last {seen:?}");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn finished(backend: &SwarmDriver, name: &str) -> Observation {
    until(backend, name, "finished", |s| {
        matches!(
            s.task,
            TaskState::Complete | TaskState::Failed | TaskState::Rejected
        )
    })
    .await
}

/// Asks until the stop is confirmed; says how often it was not.
async fn removed(backend: &SwarmDriver, name: &str) -> u32 {
    let start = Instant::now();
    let mut unconfirmed = 0;
    while let Err(e) = backend.stop(name).await {
        assert_eq!(e.kind, DriverErrorKind::Ambiguous, "{e}");
        println!("remove: {e}");
        unconfirmed += 1;
        assert!(start.elapsed() < WAIT, "never confirmed");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(backend.inspect(name).await.unwrap().is_none());
    unconfirmed
}

async fn biggest() -> BusInfo {
    backend("lab")
        .buses()
        .await
        .unwrap()
        .into_iter()
        .filter(|w| w.eligible)
        .max_by_key(|w| w.total.nano_cpus)
        .expect("an eligible bus")
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn the_manager_and_both_buses_are_seen() {
    let backend = backend("lab");
    println!("{}", backend.health().await.unwrap());
    let buses = backend.buses().await.unwrap();
    println!("{buses:#?}");
    assert_eq!(buses.iter().filter(|w| w.eligible).count(), 2);
    assert_ne!(buses[0].total.nano_cpus, buses[1].total.nano_cpus);
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn limits_reach_the_cgroup_and_one_name_runs_once() {
    let backend = backend("lab");
    // Swap must be zero: through bollard this was never checked before.
    let spec = small(
        "cd /sys/fs/cgroup; echo swap=$(cat memory.swap.max) mem=$(cat memory.max) \
         pids=$(cat pids.max) cpu=$(cat cpu.max); grep NoNewPrivs /proc/self/status; echo err >&2",
    );
    let name = spec.name();
    backend.launch(&spec).await.unwrap();
    let again = backend.launch(&spec).await.unwrap_err();
    assert_eq!(again.kind, DriverErrorKind::AlreadyExists, "{again}");
    let seen = finished(&backend, &name).await;
    assert_eq!((seen.task, seen.exit_code), (TaskState::Complete, Some(0)));
    assert!(seen.bus_id.is_some());
    let out: String = backend
        .output(&name, 0, 1 << 20)
        .await
        .unwrap()
        .chunks
        .into_iter()
        .map(|c| c.data)
        .collect();
    println!("{out}");
    assert!(
        out.contains("swap=0 mem=134217728 pids=64 cpu=50000 100000"),
        "{out}"
    );
    assert!(out.contains("err"));
    assert!(out.contains("NoNewPrivs:\t1"), "{out}");
    assert_eq!(backend.list_owned().await.unwrap().len(), 1);
    removed(&backend, &name).await;
    assert!(backend.list_owned().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn failures_carry_the_exit_code_and_a_missing_image_is_rejected() {
    let backend = backend("lab");
    for (script, code) in [("exit 4", 4), ("tail /dev/zero", 137)] {
        let spec = spec(script, 500_000_000, 32 * MIB);
        backend.launch(&spec).await.unwrap();
        let seen = finished(&backend, &spec.name()).await;
        assert_eq!((seen.task, seen.exit_code), (TaskState::Failed, Some(code)));
        removed(&backend, &spec.name()).await;
    }
    let mut missing = small("true");
    let (repo, _) = missing.image.split_once("@sha256:").unwrap();
    missing.image = format!("{repo}@sha256:{}", "0".repeat(64));
    backend.launch(&missing).await.unwrap();
    let seen = finished(&backend, &missing.name()).await;
    assert_eq!((seen.task, seen.exit_code), (TaskState::Rejected, None));
    removed(&backend, &missing.name()).await;
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn a_full_fleet_waits_and_freed_capacity_is_used() {
    let backend = backend("lab");
    let all = biggest().await.total.nano_cpus;
    let first = spec("sleep 15", all, 64 * MIB);
    let second = spec("true", all, 64 * MIB);
    let huge = spec("true", all * 16, 64 * MIB);
    backend.launch(&first).await.unwrap();
    until(&backend, &first.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    backend.launch(&second).await.unwrap();
    backend.launch(&huge).await.unwrap();
    let full = TaskState::Pending(PendingReason::InsufficientResources);
    for name in [second.name(), huge.name()] {
        until(&backend, &name, "pending", |s| s.task == full).await;
    }
    assert_eq!(
        finished(&backend, &second.name()).await.task,
        TaskState::Complete
    );
    assert_eq!(
        backend.inspect(&huge.name()).await.unwrap().unwrap().task,
        full
    );
    for name in [first.name(), second.name(), huge.name()] {
        removed(&backend, &name).await;
    }
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn a_stop_is_unconfirmed_while_the_container_still_runs() {
    let backend = backend("lab");
    let spec = small("trap '' TERM; while :; do sleep 1; done");
    backend.launch(&spec).await.unwrap();
    until(&backend, &spec.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    let first = backend.stop(&spec.name()).await.unwrap_err();
    assert_eq!(first.kind, DriverErrorKind::Ambiguous, "{first}");
    let during = backend.inspect(&spec.name()).await.unwrap();
    println!("while stopping: {during:?}");
    assert_eq!(during.expect("still on record").task, TaskState::Running);
    removed(&backend, &spec.name()).await;
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn another_fleets_service_is_left_alone() {
    let (ours, theirs) = (backend("lab"), backend("other"));
    let mut spec = small("sleep 60");
    spec.fleet = "other".into();
    theirs.launch(&spec).await.unwrap();
    let name = spec.name();
    assert!(ours.inspect(&name).await.unwrap().is_none());
    assert!(ours.list_owned().await.unwrap().is_empty());
    let refused = ours.stop(&name).await.unwrap_err();
    assert_eq!(refused.kind, DriverErrorKind::NotOwned);
    assert!(theirs.inspect(&name).await.unwrap().is_some());
    removed(&theirs, &name).await;
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn the_coordinator_runs_a_passenger_through_a_restart_and_keeps_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let mut config = DepotConfig::default();
        config.fleet.name = "lab".into();
        config.server.state_dir = dir.path().to_path_buf();
        config.images.insert(
            "passenger".into(),
            Image {
                reference: image(),
                platform: platform(),
                toolchains: Vec::new(),
            },
        );
        Coordinator::open(
            config,
            None,
            Arc::new(backend("lab")),
            Arc::new(SystemClock),
        )
        .unwrap()
    };
    let alice = Principal {
        name: "alice".into(),
        operator: false,
    };
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["sh", "-c", "echo ran; sleep 5"],
        "image": "passenger",
        "resources": {"nano_cpus": 500_000_000u64, "memory_bytes": 128 * MIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "lab",
        "platform": platform(),
    }))
    .unwrap();

    let first = open();
    let passenger = first.submit(&alice, &request).unwrap().ticket_id;
    first.reconcile().await.unwrap();
    drop(first);

    let second = open();
    let start = Instant::now();
    while !second.status(&alice, passenger).unwrap().state.is_settled() {
        assert!(start.elapsed() < WAIT);
        second.reconcile().await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let status = second.status(&alice, passenger).unwrap();
    println!("{status:#?}");
    assert_eq!(status.state, PassengerState::Succeeded);
    assert!(status.trip.bus_id.is_some());
    assert!(backend("lab").list_owned().await.unwrap().is_empty());
    let page = second.logs(&alice, passenger, 0, 1 << 20).await.unwrap();
    let out: String = page.chunks.iter().map(|c| c.data.as_str()).collect();
    assert_eq!(out, "ran\n");
}

/// The script around this pauses and unpauses bus B when it prints the two markers.
#[tokio::test]
#[ignore = "needs the Swarm lab and its script"]
async fn a_lost_bus_makes_the_stop_unconfirmed() {
    if std::env::var_os("DEPOT_LAB_PAUSE_B").is_none() {
        return;
    }
    let backend = backend("lab");
    let mut spec = small("sleep 600");
    spec.bus = Some(
        backend
            .buses()
            .await
            .unwrap()
            .into_iter()
            .find(|w| w.hostname.ends_with("-b"))
            .map(|w| w.id)
            .expect("the lab's bus b is listed"),
    );
    let name = spec.name();
    backend.launch(&spec).await.unwrap();
    until(&backend, &name, "running", |s| s.task == TaskState::Running).await;
    println!("DEPOT-PAUSE-B");
    until(&backend, &name, "orphaned", |s| {
        s.task == TaskState::Orphaned
    })
    .await;
    for _ in 0..2 {
        let e = backend.stop(&name).await.unwrap_err();
        println!("remove with the bus away: {e}");
        assert_eq!(e.kind, DriverErrorKind::Ambiguous);
        println!("record: {:?}", backend.inspect(&name).await.unwrap());
    }
    println!("DEPOT-UNPAUSE-B");
    removed(&backend, &name).await;
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn one_observation_agrees_with_each_call_and_costs_three() {
    let backend = backend("lab");
    let running = small("sleep 120");
    let failing = small("exit 3");
    let stubborn = small("trap '' TERM; while :; do sleep 1; done");
    for spec in [&running, &failing, &stubborn] {
        backend.launch(spec).await.unwrap();
    }
    until(&backend, &running.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    until(&backend, &stubborn.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    until(&backend, &failing.name(), "finished", |s| {
        s.task == TaskState::Failed
    })
    .await;
    backend.stop(&stubborn.name()).await.unwrap_err();

    let before = backend.readings().calls;
    let fleet_observation = backend.fleet().await.unwrap();
    assert_eq!(backend.readings().calls - before, 3);

    assert_eq!(
        fleet_observation
            .buses
            .iter()
            .filter(|w| w.eligible)
            .count(),
        2
    );
    for spec in [&running, &failing] {
        let seen = fleet_observation
            .services
            .iter()
            .find(|s| s.name == spec.name())
            .unwrap_or_else(|| panic!("{} is missing from {fleet_observation:#?}", spec.name()));
        let asked = backend.inspect(&spec.name()).await.unwrap().unwrap();
        assert_eq!(seen.task, asked.task, "{}", spec.name());
        assert_eq!(seen.exit_code, asked.exit_code, "{}", spec.name());
        assert_eq!(seen.bus_id, asked.bus_id, "{}", spec.name());
    }
    let gone = fleet_observation
        .services
        .iter()
        .find(|s| s.name == stubborn.name())
        .expect("a removed service whose container still runs stays in the fleet_observation");
    println!("removed but running: {gone:?}");
    assert_eq!(gone.task, TaskState::Running);

    for spec in [&running, &failing, &stubborn] {
        removed(&backend, &spec.name()).await;
    }
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn removing_a_stubborn_service_does_not_wait_inside_the_call() {
    let backend = backend("lab");
    let spec = small("trap '' TERM; while :; do sleep 1; done");
    backend.launch(&spec).await.unwrap();
    until(&backend, &spec.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    let started = Instant::now();
    let refused = backend.stop(&spec.name()).await.unwrap_err();
    let took = started.elapsed();
    println!("remove answered after {took:?}: {refused}");
    assert_eq!(refused.kind, DriverErrorKind::Ambiguous);
    assert!(took < Duration::from_secs(2), "{took:?}");
    removed(&backend, &spec.name()).await;
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn an_image_is_pulled_ahead_and_the_one_shot_service_goes_away() {
    let backend = backend("lab");
    let bus = biggest().await;
    let started = Instant::now();
    loop {
        match backend.prepare(&image(), &bus.id).await.unwrap() {
            Pull::Pulled => break,
            Pull::Pulling => tokio::time::sleep(Duration::from_secs(1)).await,
            Pull::Failed(why) => panic!("the pull failed: {why}"),
        }
        assert!(started.elapsed() < WAIT, "still pulling");
    }
    println!("pulled on {} after {:?}", bus.hostname, started.elapsed());
    let left: Vec<_> = backend
        .list_owned()
        .await
        .unwrap()
        .into_iter()
        .filter(|s| s.labels.contains_key("depot.prepull"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
#[ignore = "needs the Swarm lab"]
async fn a_removed_service_whose_container_still_runs_is_named_as_a_leftover() {
    let backend = backend("lab");
    let spec = small("trap '' TERM; while :; do sleep 1; done");
    backend.launch(&spec).await.unwrap();
    until(&backend, &spec.name(), "running", |s| {
        s.task == TaskState::Running
    })
    .await;
    backend.stop(&spec.name()).await.unwrap_err();
    let left = backend.sweep().await.unwrap();
    println!("{left:?}");
    let ours = left
        .iter()
        .find(|l| l.service == spec.name())
        .expect("it is listed");
    assert!(ours.bus.starts_with("bf-lab-"), "{ours:?}");
    assert!(!ours.container.is_empty());
    removed(&backend, &spec.name()).await;
    assert!(backend
        .sweep()
        .await
        .unwrap()
        .iter()
        .all(|l| l.service != spec.name()));
}
