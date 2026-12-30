#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot::pass_waits::{PassWaits, PASS_WAITS};
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::{PassengerRequest, PassengerState, Platform, TicketId};
use docker_api::{bus, task, Api, Shared};
use serde_json::json;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Rig {
    c: Arc<Coordinator>,
    api: Shared,
    swarm: Arc<SwarmDriver>,
}

async fn rig(cpus: u64, tweak: impl FnOnce(&mut DepotConfig)) -> Rig {
    rig_with_limits(cpus, 100, 3_000, tweak).await
}

async fn rig_with_limits(
    cpus: u64,
    call_ms: u64,
    stale_ms: u64,
    tweak: impl FnOnce(&mut DepotConfig),
) -> Rig {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", cpus, 256)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.keep();
    config.limits.prepull_images = false;
    tweak(&mut config);
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let swarm = Arc::new(
        SwarmDriver::new(Some(address), "local", "depot.enabled=true")
            .with_call_timeout(ms(call_ms))
            .with_stale_limit(ms(stale_ms)),
    );
    let c = Coordinator::open(config, None, swarm.clone(), Arc::new(SystemClock)).unwrap();
    Rig { c, api, swarm }
}

fn submit(c: &Coordinator, key: &str, execution_seconds: u64) -> TicketId {
    submit_with(c, key, execution_seconds, 1)
}

fn submit_with(c: &Coordinator, key: &str, execution_seconds: u64, cpus: u64) -> TicketId {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": execution_seconds,
        "idempotency_key": key,
    }))
    .unwrap();
    c.submit(&alice(), &request).unwrap().ticket_id
}

fn slow_lists(r: &Rig, state_at_start: bool, each_ms: u64) {
    let calls = vec![
        ("GET /nodes", ms(each_ms)),
        ("GET /services", ms(each_ms)),
        ("GET /tasks", ms(each_ms)),
        ("GET /info", ms(each_ms)),
    ];
    match state_at_start {
        true => r.api.lock().unwrap().late = calls,
        false => r.api.lock().unwrap().delays = calls,
    }
}

fn drive(
    api: Shared,
    first_state: &'static str,
    life: Duration,
) -> (
    tokio::task::JoinHandle<()>,
    Arc<Mutex<HashMap<String, Instant>>>,
) {
    let born: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let seen = born.clone();
    let handle = tokio::spawn(async move {
        loop {
            {
                let mut api = api.lock().unwrap();
                let tasks: Vec<_> = api
                    .services
                    .iter()
                    .map(|s| {
                        let name = s["Spec"]["Name"].as_str().unwrap().to_string();
                        let at = *seen
                            .lock()
                            .unwrap()
                            .entry(name.clone())
                            .or_insert_with(Instant::now);
                        let state = match at.elapsed() > life {
                            true => "complete",
                            false => first_state,
                        };
                        let mut t = task(s, state, "n1", "");
                        t["ID"] = json!(format!("task-{name}"));
                        t
                    })
                    .collect();
                api.tasks = tasks;
            }
            tokio::time::sleep(ms(50)).await;
        }
    });
    (handle, born)
}

fn state(r: &Rig, ticket: TicketId) -> PassengerState {
    r.c.status(&alice(), ticket).unwrap().state
}

fn over(state: PassengerState) -> bool {
    state.is_terminal() || state == PassengerState::OutcomeUnknown
}

async fn until(r: &Rig, seconds: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(seconds) {
        let _ = r.c.reconcile().await;
        if done(r) {
            return true;
        }
        tokio::time::sleep(ms(20)).await;
    }
    false
}

async fn running_passengers(r: &Rig, count: usize, execution_seconds: u64) -> Vec<TicketId> {
    let tickets: Vec<_> = (0..count)
        .map(|n| submit(&r.c, &format!("k{n}"), execution_seconds))
        .collect();
    let all_started = until(r, 20, |r| {
        tickets
            .iter()
            .all(|t| state(r, *t) == PassengerState::Running)
    })
    .await;
    assert!(all_started);
    tickets
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_that_is_really_gone_settles_and_frees_its_seat_with_every_read_slow_793() {
    for state_at_start in [false, true] {
        let r = rig(3, |_| {}).await;
        let (sim, _) = drive(r.api.clone(), "running", Duration::from_secs(1_000));
        let tickets = running_passengers(&r, 3, 600).await;
        let next = submit(&r.c, "next", 600);
        slow_lists(&r, state_at_start, 400);
        {
            let mut api = r.api.lock().unwrap();
            api.services.clear();
            api.tasks.clear();
        }
        let settled = until(&r, 30, |r| {
            tickets.iter().all(|t| over(state(r, *t))) && state(r, next) != PassengerState::Queued
        })
        .await;
        sim.abort();
        assert!(settled, "state at start {state_at_start}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_is_confirmed_when_every_read_takes_longer_than_the_call_limit_793() {
    for state_at_start in [false, true] {
        let r = rig(8, |_| {}).await;
        let (sim, _) = drive(r.api.clone(), "running", Duration::from_secs(1_000));
        let tickets = running_passengers(&r, 3, 600).await;
        slow_lists(&r, state_at_start, 400);
        for t in &tickets {
            r.c.cancel(&alice(), *t).unwrap();
        }
        let settled = until(&r, 30, |r| tickets.iter().all(|t| over(state(r, *t)))).await;
        let left = r.api.lock().unwrap().services.len();
        sim.abort();
        assert!(settled, "state at start {state_at_start}");
        assert_eq!(left, 0, "state at start {state_at_start}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_timeout_settles_when_every_read_takes_longer_than_the_call_limit_793() {
    for state_at_start in [false, true] {
        let r = rig(8, |_| {}).await;
        let (sim, _) = drive(r.api.clone(), "running", Duration::from_secs(1_000));
        let tickets = running_passengers(&r, 2, 3).await;
        slow_lists(&r, state_at_start, 400);
        let settled = until(&r, 40, |r| tickets.iter().all(|t| over(state(r, *t)))).await;
        let left = r.api.lock().unwrap().services.len();
        sim.abort();
        assert!(settled, "state at start {state_at_start}");
        assert_eq!(left, 0, "state at start {state_at_start}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_timeout_removes_the_service_when_every_read_is_slow_793() {
    for state_at_start in [false, true] {
        let r = rig(8, |config| config.limits.start_timeout_seconds = 3).await;
        let (sim, _) = drive(r.api.clone(), "pending", Duration::from_secs(1_000));
        slow_lists(&r, state_at_start, 400);
        let ticket = submit(&r.c, "k", 600);
        let seen_service = until(&r, 30, |r| !r.api.lock().unwrap().services.is_empty()).await;
        assert!(seen_service, "state at start {state_at_start}");
        let removed = until(&r, 40, |r| {
            r.api.lock().unwrap().services.is_empty() && state(r, ticket) != PassengerState::Running
        })
        .await;
        sim.abort();
        assert!(removed, "state at start {state_at_start}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fleet_stays_healthy_while_every_read_keeps_landing_793() {
    for state_at_start in [false, true] {
        let r = rig(8, |_| {}).await;
        let (sim, _) = drive(r.api.clone(), "running", Duration::from_millis(4_000));
        slow_lists(&r, state_at_start, 400);
        for n in 0..10 {
            submit(&r.c, &format!("k{n}"), 600);
        }
        let began = Instant::now();
        let mut was_healthy = false;
        let mut unhealthy_after = 0;
        while began.elapsed() < Duration::from_secs(25) {
            let _ = r.c.reconcile().await;
            match r.c.health().backend_healthy {
                true => was_healthy = true,
                false if was_healthy => unhealthy_after += 1,
                false => {}
            }
        }
        sim.abort();
        assert!(was_healthy);
        assert_eq!(unhealthy_after, 0, "state at start {state_at_start}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_of_a_read_for_one_service_is_the_flight_limit_not_the_call_limit_793() {
    let r = rig(8, |_| {}).await;
    r.api.lock().unwrap().delays = vec![("GET /services", ms(600))];
    let answered = r.swarm.other_coordinator_services().await;
    assert!(answered.is_ok(), "{answered:?}");
    r.api.lock().unwrap().delays = vec![("GET /services", ms(2_500))];
    let cut = r.swarm.other_coordinator_services().await.unwrap_err();
    assert!(cut.message.contains("1500 ms"), "{}", cut.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_renewal_of_an_answer_adds_no_reads_while_passes_keep_it_fresh_793() {
    let infos = |r: &Rig| {
        let api = r.api.lock().unwrap();
        api.calls
            .iter()
            .filter(|call| call.starts_with("GET /info"))
            .count()
    };
    let busy = rig_with_limits(8, 100, 1_000, |_| {}).await;
    let began = Instant::now();
    let mut passes = 0;
    while began.elapsed() < Duration::from_secs(6) {
        busy.c.reconcile().await.unwrap();
        passes += 1;
        tokio::time::sleep(ms(40)).await;
    }
    let read = infos(&busy);
    assert!(read <= passes + 2, "{read} reads for {passes} passes");

    let quiet = rig_with_limits(8, 100, 1_000, |_| {}).await;
    quiet.c.reconcile().await.unwrap();
    let first = infos(&quiet);
    tokio::time::sleep(ms(1_700)).await;
    let renewed = infos(&quiet) - first;
    assert!((1..=4).contains(&renewed), "{renewed} renewals in 1.7 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_reads_docker_info_once_793() {
    let r = rig(8, |_| {}).await;
    for _ in 0..3 {
        r.c.reconcile().await.unwrap();
    }
    let infos = r
        .api
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|call| call.starts_with("GET /info"))
        .count();
    assert_eq!(infos, 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_wait_counted_for_a_pass_is_its_own_wall_time_793() {
    let r = rig(8, |_| {}).await;
    r.c.reconcile().await.unwrap();
    slow_lists(&r, true, 400);
    let waits: Arc<Mutex<PassWaits>> = Arc::default();
    let foreign: Vec<_> = (0..5)
        .map(|_| {
            let swarm = r.swarm.clone();
            tokio::spawn(async move {
                let _ = swarm.buses().await;
            })
        })
        .collect();
    let began = Instant::now();
    PASS_WAITS
        .scope(waits.clone(), async {
            r.swarm.health().await.unwrap();
            r.swarm.fleet().await.unwrap();
        })
        .await;
    for one in foreign {
        let _ = one.await;
    }
    let counted = waits.lock().unwrap().total();
    let took = began.elapsed();
    assert!(counted >= ms(150), "{counted:?}");
    assert!(counted <= took + ms(50), "{counted:?} of {took:?}");
    assert!(counted <= ms(400), "{counted:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_slow_only_on_reads_is_not_held_as_degraded_and_keeps_its_real_duration_793() {
    let r = rig_with_limits(8, 5_000, 150_000, |_| {}).await;
    submit_with(&r.c, "filling", 600, 8);
    r.c.reconcile().await.unwrap();
    r.api.lock().unwrap().late = vec![
        ("GET /nodes", Duration::from_secs(9)),
        ("GET /services", Duration::from_secs(9)),
        ("GET /tasks", Duration::from_secs(9)),
        ("GET /info", Duration::from_secs(9)),
    ];
    let waiting = submit_with(&r.c, "waiting", 600, 8);
    for _ in 0..4 {
        let _ = r.c.reconcile().await;
    }
    let reason =
        r.c.status(&alice(), waiting)
            .unwrap()
            .reason
            .unwrap_or_default();
    assert!(!reason.contains("control plane degraded"), "{reason}");
    let p50 = r.c.fleet_status().await.pass_duration_ms_p50.unwrap();
    assert!(p50 >= 5_000, "{p50}");
}
