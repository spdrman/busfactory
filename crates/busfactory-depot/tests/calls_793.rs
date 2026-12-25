#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;
#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{service_name, Backend};
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::{PassengerRequest, Platform, TicketId};
use docker_api::{bus, Api, Shared};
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

fn submit(c: &Coordinator, key: &str) -> TicketId {
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap();
    c.submit(&alice(), &request).unwrap().ticket_id
}

struct Rig {
    dir: std::path::PathBuf,
    c: Arc<Coordinator>,
    api: Shared,
    swarm: Arc<SwarmBackend>,
}

fn unknown_outcomes(r: &Rig) -> i64 {
    let db = rusqlite::Connection::open(r.dir.join("journal.sqlite")).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM events WHERE state = 'outcome_unknown'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

async fn rig(call_ms: u64, stale_ms: u64) -> Rig {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 64, 256)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    let dir = dir.keep();
    config.server.state_dir = dir.clone();
    config.limits.prepull_images = false;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let swarm = Arc::new(
        SwarmBackend::new(Some(address), "local", "depot.enabled=true")
            .with_call_timeout(ms(call_ms))
            .with_stale_limit(ms(stale_ms)),
    );
    let c = Coordinator::open(config, None, swarm.clone(), Arc::new(SystemClock)).unwrap();
    Rig { dir, c, api, swarm }
}

async fn placed_in(
    name: &str,
    state_at_start: bool,
    warm: bool,
    delays: [u64; 4],
    poll: Option<u64>,
    window_ms: u64,
) -> (usize, i64) {
    let r = rig(100, 3_000).await;
    if warm {
        r.c.reconcile().await.unwrap();
    }
    let slow = vec![
        ("GET /nodes", ms(delays[0])),
        ("GET /services", ms(delays[1])),
        ("GET /tasks", ms(delays[2])),
        ("GET /info", ms(delays[3])),
    ];
    match state_at_start {
        true => r.api.lock().unwrap().late = slow,
        false => r.api.lock().unwrap().delays = slow,
    }
    let poller = poll.map(|every| {
        let swarm = r.swarm.clone();
        tokio::spawn(async move {
            loop {
                let _ = swarm.buses().await;
                tokio::time::sleep(ms(every)).await;
            }
        })
    });
    let began = Instant::now();
    let mut placed = 0;
    submit(&r.c, "k0");
    while began.elapsed() < ms(window_ms) {
        let _ = r.c.reconcile().await;
        if r.api.lock().unwrap().services.len() > placed {
            placed += 1;
            submit(&r.c, &format!("k{placed}"));
        }
        tokio::time::sleep(ms(20)).await;
    }
    if let Some(poller) = poller {
        poller.abort();
    }
    println!(
        "RATE {name}: {placed} placed in {} s of scaled time (20 ms is 1 s), outcome unknown {}",
        window_ms / 20,
        unknown_outcomes(&r)
    );
    (placed, unknown_outcomes(&r))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn placement_goes_on_with_every_read_slow_793() {
    let same = |d: u64| [d; 4];
    let cases: Vec<(&'static str, bool, [u64; 4], Option<u64>)> = vec![
        ("steady 7 s warm", true, same(140), None),
        ("steady 7 s cold", false, same(140), None),
        ("steady 20 s warm", true, same(400), None),
        ("steady 20 s cold", false, same(400), None),
        ("steady 60 s warm", true, same(1_200), None),
        ("steady 60 s cold", false, same(1_200), None),
        (
            "nodes 7 services 9 tasks 12 info 1",
            true,
            [140, 180, 240, 20],
            None,
        ),
        (
            "nodes 12 services 20 tasks 33 info 6",
            true,
            [240, 400, 660, 120],
            None,
        ),
        (
            "nodes 8 services 1 tasks 60 info 25",
            true,
            [160, 20, 1_200, 500],
            None,
        ),
        (
            "steady 20 s and the bus list asked every 5 s",
            true,
            same(400),
            Some(100),
        ),
        (
            "steady 7 s and the bus list asked every 5 s",
            true,
            same(140),
            Some(100),
        ),
        (
            "steady 60 s and the bus list asked every 5 s",
            true,
            same(1_200),
            Some(100),
        ),
    ];
    for state_at_start in [false, true] {
        let running: Vec<_> = cases
            .iter()
            .cloned()
            .map(|(name, warm, delays, poll)| {
                tokio::spawn(async move {
                    let (placed, unknown) =
                        placed_in(name, state_at_start, warm, delays, poll, 24_000).await;
                    (name, placed, unknown)
                })
            })
            .collect();
        for one in running {
            let (name, placed, unknown) = one.await.unwrap();
            assert!(
                placed >= 3,
                "{name} (state at start {state_at_start}): only {placed} placed"
            );
            assert_eq!(
                unknown, 0,
                "{name} (state at start {state_at_start}): a placed passenger was judged missing"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_is_not_judged_missing_on_a_list_that_started_before_its_create_793() {
    let r = rig(100, 3_000).await;
    r.c.reconcile().await.unwrap();
    r.api.lock().unwrap().late = vec![("GET /services", ms(400)), ("GET /tasks", ms(400))];
    let began = Instant::now();
    let mut placed = 0;
    submit(&r.c, "k0");
    while began.elapsed() < ms(8_000) {
        let _ = r.c.reconcile().await;
        if r.api.lock().unwrap().services.len() > placed {
            placed += 1;
            submit(&r.c, &format!("k{placed}"));
        }
        tokio::time::sleep(ms(20)).await;
    }
    assert!(placed >= 2, "only {placed} placed");
    assert_eq!(unknown_outcomes(&r), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn time_spent_waiting_on_reads_does_not_count_as_a_stalled_pass_793() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(8, 16))]);
    fleet.backend.delay("health", Duration::from_millis(5_200));
    fleet.backend.set_waits_on_reads_ms(5_200);
    for n in 0..3 {
        fleet.submit(&format!("k{n}"), 1);
        fleet.coordinator.reconcile().await.unwrap();
    }
    fleet.submit("k3", 1);
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.backend.creates(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_create_that_takes_longer_than_the_call_limit_is_not_cancelled_793() {
    for late in [false, true] {
        let r = rig(100, 3_000).await;
        r.c.reconcile().await.unwrap();
        let slow = vec![("POST /services", ms(160))];
        match late {
            true => r.api.lock().unwrap().late = slow,
            false => r.api.lock().unwrap().delays = slow,
        }
        submit(&r.c, "k");
        let began = Instant::now();
        while began.elapsed() < ms(8_000) && r.api.lock().unwrap().services.is_empty() {
            let _ = r.c.reconcile().await;
            tokio::time::sleep(ms(20)).await;
        }
        let creates = r
            .api
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with("POST /services"))
            .count();
        assert_eq!(r.api.lock().unwrap().services.len(), 1, "late {late}");
        assert_eq!(creates, 1, "late {late}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_create_in_flight_is_not_started_again_by_the_next_pass_793() {
    let r = rig(100, 3_000).await;
    r.c.reconcile().await.unwrap();
    r.api.lock().unwrap().delays = vec![("POST /services", ms(1_000))];
    submit(&r.c, "k");
    for _ in 0..6 {
        let _ = r.c.reconcile().await;
        tokio::time::sleep(ms(50)).await;
    }
    tokio::time::sleep(ms(1_200)).await;
    let creates = r
        .api
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|c| c.starts_with("POST /services"))
        .count();
    assert_eq!(creates, 1);
}

struct SlowBus {
    own: Mutex<Option<String>>,
    removed: Mutex<Vec<String>>,
}

#[async_trait]
impl BusDocker for SlowBus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        tokio::time::sleep(ms(500)).await;
        Ok(Vec::new())
    }
    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(self
            .own
            .lock()
            .unwrap()
            .iter()
            .map(|own| Resource {
                id: "c1".into(),
                name: own.clone(),
                bytes: 1,
                volume: false,
                service: Some(own.clone()),
            })
            .collect())
    }
    async fn remove_container(&self, id: &str) -> Result<(), String> {
        self.removed.lock().unwrap().push(id.to_owned());
        Ok(())
    }
    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_janitor_leaves_a_passenger_that_boarded_while_it_was_looking_793() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    fleet.coordinator.reconcile().await.unwrap();
    let bus = Arc::new(SlowBus {
        own: Mutex::default(),
        removed: Mutex::default(),
    });
    fleet.coordinator.set_janitor(Janitor {
        buses: [("w1".to_owned(), bus.clone() as Arc<dyn BusDocker>)].into(),
        policy: Policy {
            approved: Vec::new(),
            keep_last: 5,
            fleet_repos: Vec::new(),
        },
    });
    let c = fleet.coordinator.clone();
    let janitor = tokio::spawn(async move { c.cleanup_pass().await });
    tokio::time::sleep(ms(100)).await;
    let passenger = fleet.submit("a", 1);
    fleet.coordinator.reconcile().await.unwrap();
    *bus.own.lock().unwrap() = Some(service_name("local", passenger, 1));
    janitor.await.unwrap();
    assert!(bus.removed.lock().unwrap().is_empty());
}

fn reason_of(fleet: &fleet_rig::Fleet, ticket: TicketId) -> String {
    fleet
        .coordinator
        .status(&alice(), ticket)
        .unwrap()
        .reason
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_wait_for_an_answer_is_journalled_only_after_a_minute_793() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(1, 8))]);
    fleet.submit("a", 1);
    fleet.tick().await;
    let waiting = fleet.submit("b", 1);
    fleet.tick().await;
    let real = reason_of(&fleet, waiting);
    assert!(!real.contains("an answer from the manager"), "{real}");
    fleet.backend.set_stale_reads(&[("list services", 20_000)]);
    for _ in 0..4 {
        fleet.clock.advance(10_000);
        fleet.tick().await;
        assert_eq!(reason_of(&fleet, waiting), real);
    }
    fleet.clock.advance(30_000);
    fleet.tick().await;
    assert!(reason_of(&fleet, waiting).contains("an answer from the manager"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "runs for minutes in real time, with the default limits"]
async fn default_limits_place_with_every_read_at_twenty_seconds_793() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: vec![bus("n1", 64, 256)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().to_path_buf();
    config.limits.prepull_images = false;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    let swarm = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_call_timeout(ms(config.limits.docker_call_timeout_ms))
        .with_stale_limit(Duration::from_secs(config.limits.manager_stale_seconds));
    let c = Coordinator::open(config, None, Arc::new(swarm), Arc::new(SystemClock)).unwrap();
    let twenty = Duration::from_secs(20);
    api.lock().unwrap().delays = vec![
        ("GET /nodes", twenty),
        ("GET /services", twenty),
        ("GET /tasks", twenty),
        ("GET /info", twenty),
    ];
    let running = c.clone();
    let handle = tokio::spawn(async move { running.run().await });
    let began = Instant::now();
    let mut placed = 0;
    let mut waits = Vec::new();
    let mut last = Instant::now();
    submit(&c, "k0");
    while began.elapsed() < Duration::from_secs(300) {
        if api.lock().unwrap().services.len() > placed {
            waits.push(last.elapsed().as_secs());
            placed += 1;
            submit(&c, &format!("k{placed}"));
            last = Instant::now();
        }
        tokio::time::sleep(ms(200)).await;
    }
    handle.abort();
    println!("REAL default limits, every read 20 s: {placed} placed in 5 min, waits {waits:?} s");
    assert!(placed >= 3, "only {placed} placed");
}
