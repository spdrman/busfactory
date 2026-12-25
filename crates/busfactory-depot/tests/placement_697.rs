use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerState, ResourceRequest, TicketId};
use rusqlite::Connection;
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const URL: &str = "https://coordinator.local:8787";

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

fn load(io_pct: u32) -> BusLoad {
    BusLoad {
        cpu_pct: 0,
        io_pct,
        memory_pct: 1,
        load1_x100: 100,
        cpu_busy_pct: None,
    }
}

struct Fleet {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(engines: &[&str], extra: &str) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus("big", size(8, 16));
    backend.add_bus("calm", size(6, 12));
    let table: Vec<String> = engines
        .iter()
        .map(|n| format!("{n} = \"tcp://127.0.0.1:1\""))
        .collect();
    let mut config = DepotConfig::parse(&format!(
        "[fleet]\nbus_engines = {{ {} }}\n{extra}",
        table.join(", ")
    ))
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some(URL.into());
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        dir,
        clock,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, id: &str, cpus: u64, extra: Value) -> TicketId {
        let mut body = json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": id,
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.coordinator
            .submit(&alice(), &serde_json::from_value(body).unwrap())
            .unwrap()
            .ticket_id
    }

    fn keyed(&self, id: &str, key: &str) -> TicketId {
        self.submit(id, 1, json!({"cache_key": key}))
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    fn placed_on(&self, passenger: TicketId) -> Option<String> {
        self.status(passenger).trip.bus_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    async fn end(&self, passenger: TicketId) {
        self.coordinator.cancel(&alice(), passenger).unwrap();
        self.tick().await;
    }

    fn copies(&self) -> Vec<(String, String, bool)> {
        Connection::open(self.dir.path().join("state").join("journal.sqlite"))
            .unwrap()
            .prepare("SELECT key, bus, doomed FROM cache_key_buses ORDER BY key, bus")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

async fn holder_is_big(fleet: &Fleet) {
    let first = fleet.keyed("first", "feature-x");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(first).as_deref(), Some("big"));
    fleet.end(first).await;
}

#[tokio::test]
async fn the_bus_that_holds_the_volume_wins_over_a_better_scored_one_697() {
    let fleet = fleet(&["big", "calm"], "");
    holder_is_big(&fleet).await;
    fleet.coordinator.report_load("big", load(25));
    fleet.coordinator.report_load("calm", load(0));
    let unkeyed = fleet.submit("plain", 1, json!({}));
    fleet.tick().await;
    fleet.clock.advance(30_000);
    fleet.coordinator.report_load("big", load(25));
    fleet.coordinator.report_load("calm", load(0));
    let again = fleet.keyed("again", "feature-x");
    let other_key = fleet.keyed("other", "feature-y");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(unkeyed).as_deref(), Some("calm"));
    assert_eq!(fleet.placed_on(other_key).as_deref(), Some("calm"));
    assert_eq!(fleet.placed_on(again).as_deref(), Some("big"));
}

#[tokio::test]
async fn a_full_holder_is_waited_for_and_then_the_passenger_starts_cold_elsewhere_and_the_holder_moves_697(
) {
    let fleet = fleet(&["big", "calm"], "");
    holder_is_big(&fleet).await;
    let filler = fleet.submit("filler", 8, json!({}));
    fleet.tick().await;
    assert_eq!(fleet.placed_on(filler).as_deref(), Some("big"));
    let waiting = fleet.keyed("again", "feature-x");
    fleet.tick().await;
    let status = fleet.status(waiting);
    assert_eq!(status.state, PassengerState::Queued);
    let reason = status.reason.unwrap_or_default();
    assert!(
        reason.contains("big") && reason.contains("cache"),
        "{reason}"
    );
    fleet.clock.advance(119_000);
    fleet.tick().await;
    assert_eq!(fleet.status(waiting).state, PassengerState::Queued);
    fleet.clock.advance(2_000);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(waiting).as_deref(), Some("calm"));
    assert_eq!(
        fleet.copies(),
        [
            ("feature-x".to_string(), "big".to_string(), true),
            ("feature-x".to_string(), "calm".to_string(), false),
        ]
    );
}

#[tokio::test]
async fn the_wait_for_a_full_holder_is_configurable_697() {
    let fleet = fleet(&["big", "calm"], "[cache]\naffinity_wait_seconds = 30\n");
    holder_is_big(&fleet).await;
    fleet.submit("filler", 8, json!({}));
    fleet.tick().await;
    let waiting = fleet.keyed("again", "feature-x");
    fleet.tick().await;
    fleet.clock.advance(31_000);
    fleet.tick().await;
    assert_eq!(fleet.placed_on(waiting).as_deref(), Some("calm"));
}

#[tokio::test]
async fn an_out_holder_means_a_cold_start_at_once_and_never_unschedulable_697() {
    let fleet = fleet(&["big", "calm"], "");
    holder_is_big(&fleet).await;
    fleet
        .backend
        .set_availability("big", busfactory_depot_core::bus::Availability::Draining);
    let passenger = fleet.keyed("again", "feature-x");
    fleet.tick().await;
    assert_eq!(
        fleet.placed_on(passenger).as_deref(),
        Some("calm"),
        "{:?}",
        fleet.status(passenger).reason
    );
}

#[tokio::test]
async fn an_automatic_retry_still_avoids_the_bus_that_failed_even_when_it_holds_the_volume_697() {
    let fleet = fleet(&["big", "calm"], "");
    let passenger = fleet.submit(
        "again",
        1,
        json!({"cache_key": "feature-x", "retries": 1, "retry_on_timeout": true}),
    );
    fleet.tick().await;
    assert_eq!(fleet.placed_on(passenger).as_deref(), Some("big"));
    fleet.clock.advance(2_500_000);
    fleet.tick().await;
    fleet.clock.advance(600_000);
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(
        status.trip.number, 2,
        "{:?} {:?}",
        status.state, status.reason
    );
    assert_eq!(status.trip.bus_id.as_deref(), Some("calm"));
}

#[tokio::test]
async fn a_bus_without_an_engine_address_never_becomes_the_holder_697() {
    let fleet = fleet(&["calm"], "");
    let first = fleet.keyed("first", "feature-x");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(first).as_deref(), Some("big"));
    assert!(fleet.copies().is_empty());
    fleet.end(first).await;
    fleet.coordinator.report_load("big", load(25));
    let again = fleet.keyed("again", "feature-x");
    fleet.tick().await;
    assert_eq!(fleet.placed_on(again).as_deref(), Some("calm"));
    assert_eq!(fleet.copies().len(), 1);
}
