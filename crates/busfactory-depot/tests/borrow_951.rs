use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::clock::{Clock, FakeClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::report::{FinalReport, Termination};
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

struct Fleet {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn fleet(config: &str, buses: &[(&str, u64)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, cpus) in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 64 * GIB,
            },
        );
    }
    let file = dir.path().join("config.toml");
    let state = dir.path().join("state");
    let image = format!("registry.local/depot-rust@sha256:{}", "a".repeat(64));
    std::fs::write(
        &file,
        format!(
            "[server]\nstate_dir = {state:?}\n{config}\n[images.rust]\nreference = \"{image}\"\n"
        ),
    )
    .unwrap();
    let mut config = DepotConfig::parse(config).unwrap();
    config.server.state_dir = state;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    coordinator.set_config_path(Some(file));
    Fleet {
        dir,
        clock,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn _dir_path(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn submit(&self, key: &str, queue: &str, cpus: u64, seconds: u64) -> TicketId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": seconds,
            "idempotency_key": key,
        });
        if !queue.is_empty() {
            wanted["queue"] = serde_json::json!(queue);
        }
        let request: PassengerRequest = serde_json::from_value(wanted).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn trip(&self, passenger: TicketId) -> u32 {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .trip
            .number
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    async fn after(&self, seconds: u64) {
        self.clock.advance(seconds * 1000);
        self.tick().await;
    }

    fn placed_on(&self, passenger: TicketId, trip: u32) -> Option<Launch> {
        self.backend.spec(&service_name("local", passenger, trip))
    }

    fn lands_on(&self, passenger: TicketId, bus: &str) -> bool {
        self.placed_on(passenger, self.trip(passenger))
            .is_some_and(|spec| spec.bus.as_deref() == Some(bus))
    }

    fn audited(&self, kind: &str) -> Vec<serde_json::Value> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| entry.detail)
            .collect()
    }
}

const LENDING: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
lend_to = ["default"]
reclaim_grace_seconds = 120
settle_seconds = 30
"#;

const NOT_LENDING: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
"#;

const CAPPED: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.default]
max_running = 2

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
lend_to = ["default"]
"#;

const NO_QUEUES: &str = r#"
[buses.colima]
labels = ["bench"]
exclusive = ["bench"]
"#;

async fn borrowing_fleet() -> (Fleet, TicketId, TicketId) {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    let on_plain = fleet.submit("on-plain", "", 1, 3600);
    let borrower = fleet.submit("borrower", "", 1, 3600);
    fleet.tick().await;
    (fleet, on_plain, borrower)
}

#[tokio::test]
async fn a_default_passenger_rides_the_bench_bus_while_bench_is_empty_951() {
    let (fleet, on_plain, borrower) = borrowing_fleet().await;
    assert!(fleet.lands_on(on_plain, "plain"));
    assert_eq!(fleet.state(borrower), PassengerState::Running);
    assert!(fleet.lands_on(borrower, "colima"));
}

#[tokio::test]
async fn a_default_passenger_does_not_ride_the_bench_bus_while_a_bench_passenger_runs_951() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    let bench = fleet.submit("bench", "bench", 1, 600);
    let on_plain = fleet.submit("on-plain", "", 1, 3600);
    let waiting = fleet.submit("waiting", "", 1, 3600);
    fleet.tick().await;
    assert!(fleet.lands_on(bench, "colima"));
    assert!(fleet.lands_on(on_plain, "plain"));
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    assert!(fleet.placed_on(waiting, 1).is_none());
}

#[tokio::test]
async fn nothing_is_lent_when_no_queues_are_configured_951() {
    let fleet = fleet(NO_QUEUES, &[("open", 1), ("colima", 4)]);
    let first = fleet.submit("first", "", 1, 3600);
    let second = fleet.submit("second", "", 1, 3600);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "open"));
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.placed_on(second, 1).is_none());
}

#[tokio::test]
async fn a_bench_submit_stops_new_borrowers_at_once_and_starts_within_grace_plus_settle_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    let bench = fleet.submit("bench", "bench", 1, 600);
    let late = fleet.submit("late", "", 1, 3600);
    fleet.tick().await;
    assert_eq!(fleet.state(bench), PassengerState::Queued);
    let reason = fleet.reason(bench);
    assert!(reason.contains("waits for colima to clear"), "{reason}");
    assert_eq!(fleet.state(late), PassengerState::Queued);
    assert!(fleet.placed_on(late, 1).is_none());
    fleet.after(119).await;
    assert_eq!(fleet.state(borrower), PassengerState::Running);
    assert_eq!(fleet.state(bench), PassengerState::Queued);
    fleet.after(2).await;
    assert_eq!(fleet.state(borrower), PassengerState::Queued);
    assert_eq!(fleet.trip(borrower), 2);
    assert_eq!(fleet.state(bench), PassengerState::Queued);
    fleet.after(31).await;
    assert_eq!(fleet.state(bench), PassengerState::Running);
    assert!(fleet.lands_on(bench, "colima"));
    assert_eq!(fleet.state(borrower), PassengerState::Queued);
}

#[tokio::test]
async fn a_reclaimed_passenger_gets_a_new_trip_that_uses_no_trip_limit_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    for round in 1..=3u32 {
        fleet
            .backend
            .set_availability("colima", Availability::Draining);
        fleet.tick().await;
        assert_eq!(
            fleet.state(borrower),
            PassengerState::Queued,
            "round {round}"
        );
        assert_eq!(fleet.trip(borrower), round + 1, "round {round}");
        fleet
            .backend
            .set_availability("colima", Availability::Ready);
        fleet.tick().await;
        assert_eq!(
            fleet.state(borrower),
            PassengerState::Running,
            "round {round}"
        );
        assert!(fleet.lands_on(borrower, "colima"), "round {round}");
    }
    assert_eq!(fleet.trip(borrower), 4);
}

#[tokio::test]
async fn a_bus_that_stops_being_ready_reclaims_its_borrowers_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    assert_eq!(fleet.state(borrower), PassengerState::Running);
    fleet
        .backend
        .set_availability("colima", Availability::Draining);
    fleet.tick().await;
    assert_eq!(fleet.state(borrower), PassengerState::Queued);
    assert_eq!(fleet.trip(borrower), 2);
    assert!(!fleet
        .backend
        .has_service(&service_name("local", borrower, 1)));
}

#[tokio::test]
async fn a_paused_bus_lends_nothing_951() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    fleet
        .backend
        .set_availability("colima", Availability::Draining);
    let on_plain = fleet.submit("on-plain", "", 1, 3600);
    let waiting = fleet.submit("waiting", "", 1, 3600);
    fleet.tick().await;
    assert!(fleet.lands_on(on_plain, "plain"));
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    assert!(fleet.placed_on(waiting, 1).is_none());
}

#[tokio::test]
async fn borrowed_passengers_count_against_their_own_queue_and_not_the_lender_951() {
    let fleet = fleet(CAPPED, &[("plain", 1), ("colima", 4)]);
    let first = fleet.submit("first", "", 1, 3600);
    let second = fleet.submit("second", "", 1, 3600);
    let third = fleet.submit("third", "", 1, 3600);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "plain"));
    assert!(fleet.lands_on(second, "colima"));
    assert_eq!(fleet.state(third), PassengerState::Queued);
    let reason = fleet.reason(third);
    assert!(
        reason.contains("queue default is at its limit of 2 running"),
        "{reason}"
    );
}

#[tokio::test]
async fn the_lender_one_at_a_time_limit_does_not_apply_to_borrowers_951() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    let first = fleet.submit("first", "", 1, 3600);
    let second = fleet.submit("second", "", 1, 3600);
    let third = fleet.submit("third", "", 1, 3600);
    fleet.tick().await;
    assert!(fleet.lands_on(first, "plain"));
    assert!(fleet.lands_on(second, "colima"));
    assert!(fleet.lands_on(third, "colima"));
}

#[tokio::test]
async fn the_trip_report_notes_when_the_bus_last_carried_a_borrower_951() {
    let (fleet, _on_plain, _borrower) = borrowing_fleet().await;
    let bench = fleet.submit("bench", "bench", 1, 600);
    fleet.tick().await;
    fleet.after(121).await;
    let reclaimed_at = fleet.clock.now_ms();
    fleet.after(31).await;
    let status = fleet.coordinator.status(&alice(), bench).unwrap();
    assert_eq!(status.state, PassengerState::Running);
    let trip = serde_json::to_value(&status.trip).unwrap();
    assert_eq!(trip["last_borrower_at_ms"], serde_json::json!(reclaimed_at));
}

#[tokio::test]
async fn every_lend_and_every_reclaim_is_audited_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    let lends = fleet.audited("queue_lend");
    assert_eq!(lends.len(), 1, "{lends:?}");
    assert_eq!(
        lends[0]["passenger"],
        serde_json::json!(borrower.to_string())
    );
    assert_eq!(lends[0]["bus"], "colima");
    assert_eq!(lends[0]["lender"], "bench");
    fleet
        .backend
        .set_availability("colima", Availability::Draining);
    fleet.tick().await;
    let reclaims = fleet.audited("queue_reclaim");
    assert_eq!(reclaims.len(), 1, "{reclaims:?}");
    assert_eq!(
        reclaims[0]["passenger"],
        serde_json::json!(borrower.to_string())
    );
    assert_eq!(reclaims[0]["bus"], "colima");
}

#[tokio::test]
async fn a_borrower_whose_command_already_ended_is_not_run_again_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    fleet.submit("bench", "bench", 1, 600);
    fleet.tick().await;
    fleet.clock.advance(121_000);
    let status = fleet.coordinator.status(&alice(), borrower).unwrap();
    assert_eq!(status.state, PassengerState::Running);
    let report = FinalReport {
        ticket_id: status.id,
        trip_id: status.trip.id,
        termination: Termination::Exited,
        command_exit_code: Some(0),
        signal: None,
        started_at_ms: 1,
        finished_at_ms: 2,
        last_log_seq: 0,
        logs_truncated: false,
        parcels: Vec::new(),
        missing_parcels: Vec::new(),
        oom_killed: false,
        peak_memory_bytes: None,
        peak_anon_bytes: None,
        cache: None,
        keep: None,
        cpu_usec: None,
        memory_stall_percent: None,
        refault_bytes: None,
        message: None,
        collection_error: None,
    };
    fleet.coordinator.runner_report(&status, &report).unwrap();
    fleet.tick().await;
    assert_eq!(fleet.trip(borrower), 1);
    assert!(fleet.audited("queue_reclaim").is_empty());
}

#[tokio::test]
async fn dropping_lend_to_while_a_borrower_rides_keeps_the_bench_bus_clear_951() {
    let (fleet, _on_plain, borrower) = borrowing_fleet().await;
    let state = fleet._dir_path().join("state");
    std::fs::write(
        fleet._dir_path().join("config.toml"),
        format!(
            "[server]\nstate_dir = {state:?}\n{NOT_LENDING}\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
            "a".repeat(64)
        ),
    )
    .unwrap();
    fleet.coordinator.reload("coordinator").unwrap();
    let bench = fleet.submit("bench", "bench", 1, 600);
    fleet.tick().await;
    assert_eq!(fleet.state(borrower), PassengerState::Running);
    assert_eq!(fleet.state(bench), PassengerState::Queued);
    let reason = fleet.reason(bench);
    assert!(reason.contains("waits for colima to clear"), "{reason}");
}
