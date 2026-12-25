use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn person(name: &str) -> Principal {
    Principal {
        name: name.into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(ceiling: u32) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.max_outstanding_services = ceiling;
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
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn passenger(id: &str, cpus: u64, extra: Value) -> PassengerRequest {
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
    serde_json::from_value(body).unwrap()
}

impl Fleet {
    fn submit(&self, who: &str, id: &str, cpus: u64, extra: Value) -> TicketId {
        self.coordinator
            .submit(&person(who), &passenger(id, cpus, extra))
            .unwrap()
            .ticket_id
    }

    fn keyed(&self, id: &str, key: &str) -> TicketId {
        self.submit("alice", id, 1, json!({"cache_key": key}))
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator
            .status(&person("alice"), passenger)
            .unwrap()
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.status(passenger).state
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, self.status(passenger).trip.number)
    }

    async fn ticks(&self) {
        for _ in 0..4 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn waits_for(&self, passenger: TicketId, other: TicketId, key: &str) -> bool {
        let status = self.status(passenger);
        let reason = status.reason.unwrap_or_default();
        status.state == PassengerState::Queued
            && reason.contains(&format!("waits for passenger {other} on cache key {key}"))
    }
}

#[tokio::test]
async fn the_second_passenger_on_a_key_waits_and_says_which_passenger_it_waits_for_697() {
    let fleet = fleet(32);
    let first = fleet.keyed("a", "feature-x");
    let second = fleet.keyed("b", "feature-x");
    fleet.ticks().await;
    assert_ne!(fleet.state(first), PassengerState::Queued);
    assert!(
        fleet.waits_for(second, first, "feature-x"),
        "{:?}",
        fleet.status(second).reason
    );
    assert_eq!(fleet.backend.creates(), 1);
}

#[tokio::test]
async fn other_keys_no_key_and_other_principals_run_together_697() {
    let fleet = fleet(32);
    fleet.keyed("a", "feature-x");
    fleet.keyed("b", "feature-y");
    fleet.submit("alice", "c", 1, json!({}));
    fleet.submit("bob", "d", 1, json!({"cache_key": "feature-x"}));
    fleet.ticks().await;
    assert_eq!(fleet.backend.creates(), 4);
}

#[tokio::test]
async fn the_next_passenger_starts_only_after_the_removal_of_the_first_is_confirmed_697() {
    let fleet = fleet(32);
    let first = fleet.keyed("a", "feature-x");
    let second = fleet.keyed("b", "feature-x");
    fleet.ticks().await;
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.clock.advance(601_000);
    fleet.ticks().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert!(
        fleet.waits_for(second, first, "feature-x"),
        "{:?}",
        fleet.status(second).reason
    );
    assert_eq!(fleet.backend.creates(), 1);
    fleet.backend.unstick_removal(&name);
    fleet.clock.advance(120_000);
    fleet.ticks().await;
    assert_eq!(fleet.state(first), PassengerState::TimedOut);
    assert_ne!(fleet.state(second), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 2);
}

#[tokio::test]
async fn a_high_priority_passenger_jumps_a_normal_one_on_the_same_key_697() {
    let fleet = fleet(32);
    let running = fleet.keyed("a", "feature-x");
    fleet.ticks().await;
    let normal = fleet.keyed("b", "feature-x");
    let high = fleet.submit(
        "alice",
        "c",
        1,
        json!({"cache_key": "feature-x", "priority": "high"}),
    );
    fleet.ticks().await;
    fleet.backend.finish(&fleet.name(running), 0);
    fleet.ticks().await;
    assert_ne!(fleet.state(high), PassengerState::Queued);
    assert!(
        fleet.waits_for(normal, high, "feature-x"),
        "{:?}",
        fleet.status(normal).reason
    );
}

#[tokio::test]
async fn passengers_on_a_key_keep_their_submission_order_even_when_the_first_has_no_room_697() {
    let fleet = fleet(32);
    fleet.submit("alice", "big", 3, json!({}));
    let wide = fleet.submit("alice", "wide", 3, json!({"cache_key": "feature-x"}));
    let small = fleet.keyed("small", "feature-x");
    fleet.ticks().await;
    assert_eq!(fleet.state(wide), PassengerState::Queued);
    assert!(
        fleet.waits_for(small, wide, "feature-x"),
        "{:?}",
        fleet.status(small).reason
    );
}

#[tokio::test]
async fn a_passenger_blocked_on_its_key_holds_no_service_slot_697() {
    let fleet = fleet(2);
    let first = fleet.keyed("a", "feature-x");
    let blocked = fleet.keyed("b", "feature-x");
    let free = fleet.submit("alice", "c", 1, json!({}));
    fleet.ticks().await;
    assert_ne!(fleet.state(first), PassengerState::Queued);
    assert!(fleet.waits_for(blocked, first, "feature-x"));
    assert_ne!(fleet.state(free), PassengerState::Queued);
}

#[tokio::test]
async fn a_passenger_blocked_on_its_key_sets_no_backfill_barrier_697() {
    let fleet = fleet(32);
    let first = fleet.submit("alice", "a", 2, json!({"cache_key": "feature-x"}));
    let blocked = fleet.submit("alice", "b", 4, json!({"cache_key": "feature-x"}));
    let backfill = fleet.submit("alice", "c", 1, json!({"execution_timeout_seconds": 7200}));
    fleet.ticks().await;
    assert_ne!(fleet.state(first), PassengerState::Queued);
    assert!(
        fleet.waits_for(blocked, first, "feature-x"),
        "{:?}",
        fleet.status(blocked).reason
    );
    assert_ne!(
        fleet.state(backfill),
        PassengerState::Queued,
        "{:?}",
        fleet.status(backfill).reason
    );
}

#[tokio::test]
async fn the_queue_timeout_still_ends_a_passenger_that_waits_for_its_key_697() {
    let fleet = fleet(32);
    let first = fleet.keyed("a", "feature-x");
    let waiting = fleet.submit(
        "alice",
        "b",
        1,
        json!({"cache_key": "feature-x", "queue_timeout_seconds": 20}),
    );
    fleet.ticks().await;
    assert!(fleet.waits_for(waiting, first, "feature-x"));
    fleet.clock.advance(21_000);
    fleet.ticks().await;
    assert_eq!(fleet.state(waiting), PassengerState::TimedOut);
    assert_ne!(fleet.state(first), PassengerState::TimedOut);
}
