//! #424: the coordinator's side of the targets in section 6.1 of the EPIC (#409), over the fake
//! backend and loopback HTTP, so no Swarm, image pull or network is in any number. Prints what it
//! saw; the only assertions are that the run measured what it says it did. A timing run, so it is
//! ignored by default: tools/depot-measure.sh.
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_depot::auth::Tokens;
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::backend::{service_name, Backend};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::{FakeClock, SystemClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};
use tokio::task::JoinHandle;

const BUSES: u64 = 10;
const RUNNING: usize = 20;
const QUEUED: usize = 100;

async fn start(
    config: &DepotConfig,
    backend: &Arc<FakeBackend>,
) -> (Arc<Coordinator>, HttpClient, [JoinHandle<()>; 2]) {
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), Arc::new(SystemClock)).unwrap();
    let tokens = Tokens::load_or_create(&config.server.state_dir).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = config.clone();
    client.client.url = format!("http://{}", listener.local_addr().unwrap());
    client.client.token_file = Some(config.server.state_dir.join("client.token"));
    let serving = coordinator.clone();
    let server = tokio::spawn(async move {
        server::serve(serving, tokens, listener, std::future::pending())
            .await
            .unwrap();
    });
    let running = coordinator.clone();
    let reconcile = tokio::spawn(async move {
        running.run().await;
    });
    (
        coordinator,
        HttpClient::connect(&client).unwrap(),
        [server, reconcile],
    )
}

/// Every passenger's id and state, through the API.
async fn passengers(client: &HttpClient) -> Vec<(TicketId, PassengerState)> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let page = client
            .list(&ListQuery {
                cursor,
                limit: Some(500),
                ..ListQuery::default()
            })
            .await
            .unwrap();
        all.extend(page.passengers.iter().map(|j| (j.id, j.state)));
        cursor = page.next_cursor;
        if cursor.is_none() {
            return all;
        }
    }
}

fn of(all: &[(TicketId, PassengerState)], state: PassengerState) -> Vec<TicketId> {
    all.iter().filter(|j| j.1 == state).map(|j| j.0).collect()
}

fn report(name: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1e3;
    println!(
        "MEASURE {name}: n={} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms",
        samples.len(),
        at(50),
        at(95),
        at(99),
        at(100)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a timing run: tools/depot-measure.sh"]
async fn coordinator_targets_over_the_fake_backend() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(FakeBackend::new(Arc::new(FakeClock::at(1))));
    let one = ResourceRequest {
        nano_cpus: 2_000_000_000,
        memory_bytes: 4 << 30,
    };
    for n in 0..BUSES {
        backend.add_bus(&format!("w{n}"), one);
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let (_, client, tasks) = start(&config, &backend).await;
    for n in 0..RUNNING + QUEUED {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 3600,
            "idempotency_key": format!("m{n}"),
        }))
        .unwrap();
        client.submit(&request).await.unwrap();
    }
    let settle = Instant::now();
    while of(&passengers(&client).await, PassengerState::Running).len() < RUNNING {
        assert!(settle.elapsed() < Duration::from_secs(120), "never filled");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = passengers(&client).await;
    println!(
        "MEASURE fleet: {BUSES} buses of 2 CPU, {} passengers, {} running, {} not running yet",
        all.len(),
        of(&all, PassengerState::Running).len(),
        all.len() - of(&all, PassengerState::Running).len()
    );
    for w in backend.buses().await.unwrap() {
        let used = w.reserved.unwrap();
        assert!(used.fits(&w.total), "over its seat reservations: {w:?}");
    }
    println!("MEASURE seat reservations: no bus above its declared CPU or memory");

    let ids: Vec<TicketId> = all.iter().map(|j| j.0).collect();
    let (mut status, mut list) = (Vec::new(), Vec::new());
    for n in 0..1000 {
        let t = Instant::now();
        client.status(ids[n % ids.len()]).await.unwrap();
        status.push(t.elapsed());
        let t = Instant::now();
        client.list(&ListQuery::default()).await.unwrap();
        list.push(t.elapsed());
    }
    report("status API, loopback", status);
    report("list API (default page), loopback", list);

    // From a passenger ending to the next one running in its place.
    let mut gaps = Vec::new();
    for _ in 0..30 {
        let before = passengers(&client).await;
        let running = of(&before, PassengerState::Running);
        let ending = running[0];
        let t = Instant::now();
        backend.finish(&service_name("local", ending, 1), 0);
        loop {
            let now = of(&passengers(&client).await, PassengerState::Running);
            if now.len() == RUNNING && now.iter().any(|j| !running.contains(j)) {
                break;
            }
            assert!(
                t.elapsed() < Duration::from_secs(30),
                "nothing took its place"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        gaps.push(t.elapsed());
    }
    report("freed capacity to next passenger running", gaps);

    // A coordinator that stops and one that takes over its journal. The last round above may still
    // owe a dispatch, which is not the restart's doing.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let creates = backend.creates();
    let mut recoveries = Vec::new();
    let mut tasks = tasks;
    let before = passengers(&client).await;
    for _ in 0..5 {
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
        // The old one's connections hold it, and so its lock, for a moment.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let t = Instant::now();
        let (coordinator, client, next) = start(&config, &backend).await;
        coordinator.reconcile().await.unwrap();
        let after = passengers(&client).await;
        recoveries.push(t.elapsed());
        assert_eq!(after.len(), before.len(), "a passenger was lost");
        assert_eq!(of(&after, PassengerState::Running).len(), RUNNING);
        tasks = next;
    }
    report(
        "restart: open, reconcile and list every passenger",
        recoveries,
    );
    println!(
        "MEASURE restart: services created by the five restarts: {}",
        backend.creates() - creates
    );
}
