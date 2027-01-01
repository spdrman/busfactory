use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver, Launch, TaskState};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId, TripId};
use clap::Parser;

const GIB: u64 = 1 << 30;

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

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[(&str, ResourceRequest)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, total) in buses {
        backend.add_bus(id, *total);
    }
    let mut config = DepotConfig::default();
    config.fleet.pin_after_seconds = Some(0);
    config.server.state_dir = dir.path().join("state");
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

fn request(key: &str, cpus: u64, timeout_seconds: u64, priority: Option<&str>) -> PassengerRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": timeout_seconds,
        "idempotency_key": key,
    });
    if let Some(priority) = priority {
        wanted["priority"] = priority.into();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Fleet {
    async fn foreign(&self, cpus: u64) {
        let other = Launch {
            fleet: "other".into(),
            ticket_id: TicketId::new(),
            trip_id: TripId::new(),
            trip_number: 1,
            image: format!("registry.local/other@sha256:{}", "b".repeat(64)),
            command: vec!["sleep".into(), "infinity".into()],
            env: Default::default(),
            resources: size(cpus, 2),
            pids_limit: 64,
            platform: Default::default(),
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
        };
        self.backend.launch(&other).await.unwrap();
    }

    fn submit(&self, key: &str, cpus: u64) -> TicketId {
        self.send(request(key, cpus, 600, None))
    }

    fn send(&self, wanted: PassengerRequest) -> TicketId {
        self.coordinator
            .submit(&alice(), &wanted)
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn handed_over(&self, passenger: TicketId) -> bool {
        self.backend
            .spec(&service_name("local", passenger, 1))
            .is_some()
    }

    async fn finish(&self, passenger: TicketId) {
        self.backend.finish(&service_name("local", passenger, 1), 0);
        self.tick().await;
        assert_eq!(self.state(passenger), PassengerState::Succeeded);
    }
}

#[tokio::test]
async fn a_passenger_is_handed_to_swarm_only_when_a_bus_has_room_for_it() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let passengers: Vec<TicketId> = ["a", "b", "c"].iter().map(|k| fleet.submit(k, 2)).collect();
    fleet.tick().await;
    assert_eq!(fleet.state(passengers[0]), PassengerState::Running);
    assert_eq!(fleet.state(passengers[1]), PassengerState::Running);
    assert_eq!(fleet.state(passengers[2]), PassengerState::Queued);
    assert!(
        !fleet.handed_over(passengers[2]),
        "no service for a passenger nobody has room for"
    );
    assert_eq!(fleet.backend.creates(), 2);
    assert!(fleet.backend.list_owned().await.unwrap().len() == 2);

    fleet.finish(passengers[0]).await;
    assert_eq!(fleet.state(passengers[2]), PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 3);
}

#[tokio::test]
async fn passengers_are_handed_over_in_submission_order() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let first = fleet.submit("first", 4);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    let waiting: Vec<TicketId> = ["b", "c", "d", "e"]
        .iter()
        .map(|k| fleet.submit(k, 2))
        .collect();
    fleet.tick().await;
    assert!(waiting.iter().all(|j| !fleet.handed_over(*j)));

    use PassengerState::{Queued, Running, Succeeded};
    fleet.finish(first).await;
    let states: Vec<PassengerState> = waiting.iter().map(|j| fleet.state(*j)).collect();
    assert_eq!(states, [Running, Running, Queued, Queued]);
    fleet.finish(waiting[0]).await;
    let states: Vec<PassengerState> = waiting.iter().map(|j| fleet.state(*j)).collect();
    assert_eq!(states, [Succeeded, Running, Running, Queued]);
}

#[tokio::test]
async fn an_early_big_passenger_is_not_starved_by_later_small_ones() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let small = fleet.submit("small", 2);
    fleet.tick().await;
    fleet.clock.advance(60_000);
    let big = fleet.submit("big", 4);
    let later: Vec<TicketId> = ["s2", "s3", "s4"]
        .iter()
        .map(|k| fleet.submit(k, 2))
        .collect();
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    for passenger in &later {
        assert_eq!(
            fleet.state(*passenger),
            PassengerState::Queued,
            "it would hold back the big passenger"
        );
        assert!(!fleet.handed_over(*passenger));
    }

    fleet.finish(small).await;
    assert_eq!(fleet.state(big), PassengerState::Running);
    assert!(later
        .iter()
        .all(|j| fleet.state(*j) == PassengerState::Queued));

    fleet.finish(big).await;
    assert_eq!(fleet.state(later[0]), PassengerState::Running);
    assert_eq!(fleet.state(later[1]), PassengerState::Running);
    assert_eq!(fleet.state(later[2]), PassengerState::Queued);
}

#[tokio::test]
async fn a_later_passenger_fills_a_gap_only_when_it_cannot_delay_the_head() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let small = fleet.send(request("small", 2, 3600, None));
    fleet.tick().await;
    fleet.clock.advance(60_000);
    let big = fleet.submit("big", 4);
    let long = fleet.send(request("long", 2, 7200, None));
    let short = fleet.send(request("short", 2, 120, None));
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(fleet.state(long), PassengerState::Queued);
    assert_eq!(
        fleet.state(short),
        PassengerState::Running,
        "it ends before the big passenger could start"
    );
    assert_eq!(fleet.state(small), PassengerState::Running);

    let fleet = self::fleet(&[("w1", size(8, 16))]);
    let half = fleet.submit("half", 4);
    fleet.tick().await;
    fleet.clock.advance(60_000);
    let big = fleet.submit("big", 6);
    let spare = fleet.submit("spare", 2);
    let more = fleet.submit("more", 2);
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(
        fleet.state(spare),
        PassengerState::Running,
        "the big passenger leaves 2 CPUs unused"
    );
    assert_eq!(fleet.state(more), PassengerState::Queued);
    fleet.finish(half).await;
    assert_eq!(fleet.state(big), PassengerState::Running);
}

#[tokio::test]
async fn a_more_urgent_passenger_goes_first_and_equal_ones_keep_their_order() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let busy = fleet.submit("busy", 4);
    fleet.tick().await;
    let low = fleet.send(request("low", 4, 600, Some("low")));
    let normal = fleet.send(request("normal", 4, 600, Some("normal")));
    let plain = fleet.submit("plain", 4);
    let high = fleet.send(request("high", 4, 600, Some("high")));
    fleet.tick().await;

    let mut order = Vec::new();
    for done in [busy, high, normal, plain] {
        fleet.finish(done).await;
        let running: Vec<TicketId> = [low, normal, plain, high]
            .into_iter()
            .filter(|j| fleet.state(*j) == PassengerState::Running)
            .collect();
        assert_eq!(running.len(), 1, "{running:?}");
        order.push(running[0]);
    }
    assert_eq!(order, [high, normal, plain, low]);
}

#[test]
fn the_priority_is_written_only_when_it_is_not_normal() {
    let plain = serde_json::to_value(request("a", 1, 600, None)).unwrap();
    assert!(
        plain.get("priority").is_none(),
        "older coordinators refuse unknown fields"
    );
    let normal = serde_json::to_value(request("a", 1, 600, Some("normal"))).unwrap();
    assert_eq!(plain, normal);
    let high = serde_json::to_value(request("a", 1, 600, Some("high"))).unwrap();
    assert_eq!(high["priority"], "high");
    let wrong = serde_json::json!({
        "argv": ["true"], "image": "rust", "resources": {"nano_cpus": 1, "memory_bytes": 1},
        "execution_timeout_seconds": 1, "idempotency_key": "k", "priority": "urgent",
    });
    assert!(serde_json::from_value::<PassengerRequest>(wrong).is_err());
}

#[tokio::test]
async fn a_passenger_is_pinned_to_the_bus_depot_picked_for_it() {
    let fleet = fleet(&[("roomy", size(8, 16)), ("snug", size(2, 8))]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    let spec = fleet
        .backend
        .spec(&service_name("local", passenger, 1))
        .unwrap();
    assert_eq!(
        spec.bus.as_deref(),
        Some("roomy"),
        "most room left, and the executor may not move it"
    );
    let status = fleet.coordinator.status(&alice(), passenger).unwrap();
    assert_eq!(status.trip.bus_id.as_deref(), Some("roomy"));
}

#[tokio::test]
async fn a_waiting_passenger_says_where_it_is_in_the_queue() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let busy = fleet.submit("busy", 4);
    fleet.tick().await;
    let next = fleet.submit("next", 4);
    let after = fleet.submit("after", 4);
    fleet.tick().await;
    assert!(
        fleet.reason(next).contains("number 1 in the queue"),
        "{}",
        fleet.reason(next)
    );
    assert!(
        fleet.reason(after).contains("number 2 in the queue"),
        "{}",
        fleet.reason(after)
    );
    fleet.finish(busy).await;
    assert!(
        fleet.reason(after).contains("number 1 in the queue"),
        "{}",
        fleet.reason(after)
    );
}

#[test]
fn run_and_submit_take_a_priority() {
    for action in ["run", "submit"] {
        for (level, parsed_as) in [("low", "Low"), ("normal", "Normal"), ("high", "High")] {
            let parsed = DepotCli::try_parse_from([
                "depot",
                action,
                "--priority",
                level,
                "--profile",
                "lint",
                "--",
                "true",
            ]);
            let passenger = match parsed.map(|c| c.action) {
                Ok(Some(Action::Run { passenger, .. } | Action::Submit(passenger))) => passenger,
                other => panic!("{action} --priority {level}: {other:?}"),
            };
            assert!(
                format!("{passenger:?}").contains(&format!("priority: {parsed_as}")),
                "{passenger:?}"
            );
        }
        let refused =
            DepotCli::try_parse_from(["depot", action, "--priority", "urgent", "--", "true"]);
        assert!(refused.is_err());
    }
}

#[tokio::test]
async fn a_head_that_cannot_tell_when_it_starts_does_not_hold_up_the_queue() {
    let fleet = fleet(&[("w1", size(8, 16))]);
    fleet.foreign(4).await;
    let big = fleet.submit("big", 6);
    let small = fleet.submit("small", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(
        fleet.state(small),
        PassengerState::Running,
        "depot can't see when the other fleet's 4 CPUs come back, so it must not reserve for the big passenger"
    );
}

#[tokio::test]
async fn room_held_outside_depot_counts_on_top_of_depot_passengers() {
    let fleet = fleet(&[("w1", size(8, 16))]);
    let lost = fleet.submit("lost", 2);
    fleet.tick().await;
    fleet
        .backend
        .set_task(&service_name("local", lost, 1), TaskState::Orphaned, None);
    fleet.tick().await;
    assert_eq!(fleet.state(lost), PassengerState::OutcomeUnknown);
    fleet.foreign(4).await;
    let next = fleet.submit("next", 3);
    fleet.tick().await;
    assert_eq!(
        fleet.state(next),
        PassengerState::Queued,
        "2 CPUs may still run the lost passenger and 4 belong to another fleet, so 2 are left"
    );
    assert!(!fleet.handed_over(next));
}
