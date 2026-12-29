use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::describe_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{Bus, DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};
use serde_json::json;

const GIB: u64 = 1 << 30;
const CALM: BusLoad = BusLoad {
    cpu_pct: 1,
    io_pct: 8,
    memory_pct: 0,
    load1_x100: 100,
    cpu_busy_pct: Some(6),
};

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn busy_with_io(io_pct: u32) -> BusLoad {
    BusLoad { io_pct, ..CALM }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn fleet(cpus: u64, disk_slots: Option<u32>) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "mars",
        ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: cpus * GIB,
        },
    );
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
    config.buses.insert(
        "mars".into(),
        Bus {
            disk_slots,
            ..Bus::default()
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    coordinator.report_load("mars", CALM);
    Fleet {
        _dir: dir,
        clock,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str, extra: serde_json::Value) -> TicketId {
        let mut body = json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: PassengerRequest = serde_json::from_value(body).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn round(&self, load: BusLoad) {
        self.clock.advance(30_000);
        self.coordinator.report_load("mars", load);
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn started(&self, passengers: &[TicketId]) -> usize {
        passengers
            .iter()
            .filter(|p| {
                self.coordinator.status(&alice(), **p).unwrap().state != PassengerState::Queued
            })
            .count()
    }

    async fn held_back(&self) -> String {
        self.coordinator.buses().await.buses[0]
            .held_back
            .clone()
            .unwrap_or_else(|| "not held back".into())
    }

    async fn head_lines(&self, head: TicketId) -> (String, String) {
        self.coordinator.queue().await.unwrap();
        let status = self.coordinator.status(&alice(), head).unwrap();
        let lines = describe_lines(&status).join("\n");
        let bus = lines
            .lines()
            .find(|line| line.starts_with("bus     mars"))
            .unwrap_or_default()
            .to_owned();
        (lines, bus)
    }
}

async fn heavy_started_on_a_calm_bus(
    cpus: u64,
    disk_slots: u32,
    submitted: usize,
) -> (usize, String) {
    let fleet = fleet(cpus, Some(disk_slots));
    let passengers: Vec<TicketId> = (0..submitted)
        .map(|n| fleet.submit(&format!("heavy-{n}-886"), json!({})))
        .collect();
    for _ in 0..submitted + 2 {
        fleet.round(CALM).await;
    }
    (fleet.started(&passengers), fleet.held_back().await)
}

#[tokio::test]
async fn a_27_cpu_bus_at_6_percent_busy_starts_a_fourth_heavy_passenger_886() {
    let (started, held) = heavy_started_on_a_calm_bus(27, 3, 6).await;
    assert!(
        started >= 4,
        "issue 886 point 2: a 27 cpu bus with 6% measured cpu, io pressure 8% (limit 30) and room in its cpu and memory reservations should start a fourth heavy passenger, because the heavy cap follows the bus and is not a flat 3; it started {started} and says: {held}. No derived or per-size cap exists yet, buses.<name>.disk_slots is the nearest knob and it is a flat number"
    );
}

#[tokio::test]
async fn a_6_cpu_bus_keeps_a_lower_heavy_cap_than_a_27_cpu_bus_886() {
    let (mars, _) = heavy_started_on_a_calm_bus(27, 3, 8).await;
    let (laptop, _) = heavy_started_on_a_calm_bus(6, 3, 8).await;
    assert!(
        laptop >= 1 && laptop < mars,
        "issue 886 point 2: with the same calm load the 6 cpu bus should keep a lower heavy cap than the 27 cpu bus, the 27 cpu bus started {mars} and the 6 cpu bus started {laptop}. No derived or per-size cap exists yet, buses.<name>.disk_slots is the nearest knob and it is a flat number"
    );
}

#[tokio::test]
async fn pressure_just_over_the_io_limit_rate_limits_heavy_starts_and_does_not_shut_them_886() {
    let fleet = fleet(27, None);
    let limit = fleet.coordinator.config().fleet.max_io_pressure;
    let over = busy_with_io(limit + 3);
    let passengers: Vec<TicketId> = (0..3)
        .map(|n| fleet.submit(&format!("rate-{n}-886"), json!({})))
        .collect();
    fleet.round(CALM).await;
    assert_eq!(
        fleet.started(&passengers),
        1,
        "one heavy passenger goes out on the calm reading"
    );
    fleet.round(over).await;
    let after_first = fleet.started(&passengers);
    fleet.round(over).await;
    let after_second = fleet.started(&passengers);
    let load = fleet.coordinator.buses().await.buses[0].load.unwrap();
    assert!(
        load.io_pct > limit,
        "the test needs the pressure to stay over the limit of {limit}%, it is {}%",
        load.io_pct
    );
    assert!(
        after_second >= 2,
        "issue 886 point 3: io pressure {}% against a limit of {limit}% should rate limit heavy starts, one more passenger every few seconds, not keep the bus shut; {after_second} of 3 had started after two refreshed samples 30 seconds apart and the bus says: {}",
        load.io_pct,
        fleet.held_back().await
    );
    assert!(
        after_first <= 2 && after_second <= after_first + 1,
        "issue 886 point 3: it is a rate limit, so one sample admits at most one more heavy passenger, started {after_first} after the first and {after_second} after the second"
    );
}

#[tokio::test]
async fn the_head_reason_for_a_bus_held_for_io_names_io_and_never_says_it_has_room_886() {
    let fleet = fleet(27, None);
    let head = fleet.submit("head-io-886", json!({}));
    fleet.round(busy_with_io(36)).await;
    let (lines, bus) = fleet.head_lines(head).await;
    let held = fleet.held_back().await;
    assert!(
        !held.contains("not held back"),
        "the test needs the bus held back, it says: {held}"
    );
    assert!(
        !bus.contains("has room now"),
        "issue 886 point 1: the bus is held back ({held}) so the head of the queue must not say it has room now: {lines}"
    );
    assert!(
        bus.contains("io pressure 36%") && bus.contains("30%"),
        "issue 886 point 1: the head line should name the io pressure 36% against the limit of 30%: {lines}"
    );
}

#[tokio::test]
async fn the_head_reason_for_a_bus_at_its_heavy_slots_names_the_slots_alone_886() {
    let fleet = fleet(27, Some(1));
    let first = fleet.submit("first-886", json!({}));
    fleet.round(CALM).await;
    let head = fleet.submit("head-slots-886", json!({}));
    fleet.round(CALM).await;
    assert_eq!(fleet.started(&[first]), 1);
    let (lines, bus) = fleet.head_lines(head).await;
    let held = fleet.held_back().await;
    assert!(
        !bus.contains("has room now"),
        "issue 886 point 1: the bus is held back ({held}) so the head of the queue must not say it has room now: {lines}"
    );
    assert!(
        bus.contains("1/1 heavy"),
        "issue 886 point 1: the head line should name the heavy slots 1/1: {lines}"
    );
    assert!(
        !bus.contains("io pressure"),
        "issue 886 point 1: io pressure is 8% against a limit of 30%, so the line must name only the slots and not the io pressure: {lines}"
    );
}

#[tokio::test]
async fn the_head_reason_with_full_slots_and_io_over_the_limit_names_exactly_one_limit_886() {
    let fleet = fleet(27, Some(3));
    for n in 0..3 {
        fleet.submit(&format!("slot-{n}-886"), json!({}));
        fleet.round(CALM).await;
    }
    let head = fleet.submit("head-both-886", json!({}));
    fleet.round(busy_with_io(36)).await;
    let (lines, bus) = fleet.head_lines(head).await;
    let held = fleet.held_back().await;
    assert!(
        !bus.contains("has room now"),
        "issue 886 point 1: the bus is held back ({held}) so the head of the queue must not say it has room now: {lines}"
    );
    let named = ["heavy", "io pressure", "memory", "cache key"]
        .into_iter()
        .filter(|limit| bus.contains(limit))
        .count();
    assert_eq!(
        named, 1,
        "issue 886 point 1: the head line should name the one limit that holds the passenger (heavy slots n/m, io x% against the limit, memory or cache key): {lines}"
    );
}

#[tokio::test]
async fn a_passenger_waiting_behind_a_cache_key_shows_that_key_in_the_queue_output_886() {
    let fleet = fleet(27, None);
    let key = "8auth-p2-proof-gates";
    let holder = fleet.submit("holder-886", json!({"cache_key": key}));
    let waiter = fleet.submit("waiter-886", json!({"cache_key": key}));
    fleet.round(CALM).await;
    assert_eq!(fleet.started(&[holder]), 1);
    assert_eq!(fleet.started(&[waiter]), 0);
    let queue = serde_json::to_string_pretty(&fleet.coordinator.queue().await.unwrap()).unwrap();
    let reason = format!("waits for passenger {holder} on cache key {key}");
    assert!(
        queue.contains(&reason),
        "issue 886 point 4: the queue output should show the cache key wait of each passenger, here \"{reason}\" for {waiter}. QueueResponse has no per passenger rows yet, the nearest are its profiles, head placement and cache_chains, so this reads the whole response: {queue}"
    );
}
