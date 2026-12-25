use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, PendingReason, TaskState};
use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;
const PAST_START_TIMEOUT: u64 = 601_000;
const QUEUE_TIMEOUT: u64 = 14_400;
const SHORT_QUEUE_TIMEOUT: u64 = 300;
const PAST_SHORT_QUEUE_TIMEOUT: u64 = 301_000;
const PAST_EXECUTION_TIMEOUT: u64 = 4_000_000;

struct Fleet {
    config: DepotConfig,
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Option<Arc<Coordinator>>,
}

fn fleet(buses: &[&str]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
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
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        config,
        _dir: dir,
        clock,
        backend,
        coordinator: Some(coordinator),
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

impl Fleet {
    fn coordinator(&self) -> &Arc<Coordinator> {
        self.coordinator.as_ref().unwrap()
    }

    fn submit(&self) -> TicketId {
        self.submit_as("k")
    }

    fn submit_as(&self, key: &str) -> TicketId {
        self.submit_waiting_at_most(key, QUEUE_TIMEOUT)
    }

    fn submit_waiting_at_most(&self, key: &str, queue_timeout_seconds: u64) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 3600,
            "queue_timeout_seconds": queue_timeout_seconds,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator()
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator().status(&alice(), passenger).unwrap()
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, self.status(passenger).trip.number)
    }

    async fn tick(&self) {
        self.coordinator().reconcile().await.unwrap();
    }

    async fn ticks(&self) {
        for _ in 0..3 {
            self.tick().await;
        }
    }

    async fn restart_after_the_service_was_removed(&mut self, name: &str) {
        self.backend.unstick_removal(name);
        use busfactory_depot_core::backend::Backend;
        let _ = self.backend.remove(name).await;
        assert!(!self.backend.has_service(name));
        self.restart();
    }

    fn restart(&mut self) {
        self.backend.forget_doubtful();
        self.coordinator = None;
        self.coordinator = Some(
            Coordinator::open(
                self.config.clone(),
                None,
                self.backend.clone(),
                self.clock.clone(),
            )
            .unwrap(),
        );
    }

    async fn commits_in_a_pass(&self) -> u64 {
        let before = self.coordinator().journal_commits();
        self.tick().await;
        self.coordinator().journal_commits() - before
    }

    async fn killed(&mut self, name: &str, kill: Kill) {
        match kill {
            Kill::BeforeTheRemoval => {
                self.backend.stick_removal(name);
                self.tick().await;
                assert!(self.backend.has_service(name));
                self.restart();
                self.backend.unstick_removal(name);
            }
            Kill::AfterTheRemoval => {
                self.backend.halt_after_removing(name);
                let pass =
                    tokio::time::timeout(Duration::from_secs(2), self.coordinator().reconcile())
                        .await;
                assert!(pass.is_err(), "the pass did not reach the removal");
                assert!(!self.backend.has_service(name));
                self.backend.resume_removals();
                self.restart();
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Kill {
    BeforeTheRemoval,
    AfterTheRemoval,
}

const KILLS: [Kill; 2] = [Kill::BeforeTheRemoval, Kill::AfterTheRemoval];

async fn running(buses: &[&str]) -> (Fleet, TicketId, String) {
    let fleet = fleet(buses);
    let passenger = fleet.submit();
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    let name = fleet.name(passenger);
    (fleet, passenger, name)
}

async fn starting(buses: &[&str], queue_timeout_seconds: u64) -> (Fleet, TicketId, String) {
    let fleet = fleet(buses);
    let passenger = fleet.submit_waiting_at_most("k", queue_timeout_seconds);
    fleet.tick().await;
    let name = fleet.name(passenger);
    fleet.backend.set_task(&name, TaskState::Starting, None);
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Starting);
    (fleet, passenger, name)
}

#[tokio::test]
async fn a_requeue_decided_before_a_restart_is_finished_after_it() {
    let mut fleet = fleet(&["w1", "w2"]);
    let passenger = fleet.submit();
    fleet.tick().await;
    fleet
        .backend
        .set_task(&fleet.name(passenger), TaskState::Starting, None);
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Starting);
    let name = fleet.name(passenger);
    fleet.backend.stick_removal(&name);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).trip.number, 1);
    fleet.restart_after_the_service_was_removed(&name).await;
    fleet.clock.advance(61_000);
    fleet.ticks().await;
    let now = fleet.status(passenger);
    assert_eq!(now.trip.number, 2, "{:?} {:?}", now.state, now.reason);
    assert_eq!(now.state, PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 2);
}

#[tokio::test]
async fn a_queue_timeout_decided_before_a_restart_is_finished_after_it() {
    let mut fleet = fleet(&["w1"]);
    let passenger = fleet.submit_waiting_at_most("k", SHORT_QUEUE_TIMEOUT);
    fleet.tick().await;
    fleet
        .backend
        .set_task(&fleet.name(passenger), TaskState::Starting, None);
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Starting);
    let name = fleet.name(passenger);
    fleet.backend.stick_removal(&name);
    fleet.clock.advance(PAST_SHORT_QUEUE_TIMEOUT);
    fleet.ticks().await;
    fleet.restart_after_the_service_was_removed(&name).await;
    fleet.ticks().await;
    let now = fleet.status(passenger);
    assert_eq!(now.state, PassengerState::TimedOut, "{:?}", now.reason);
    assert_eq!(
        now.reason.as_deref(),
        Some("did not start within its queue timeout")
    );
}

#[tokio::test]
async fn an_execution_timeout_decided_before_a_restart_is_finished_after_it() {
    let mut fleet = fleet(&["w1"]);
    let passenger = fleet.submit();
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    let name = fleet.name(passenger);
    fleet.backend.stick_removal(&name);
    fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
    fleet.ticks().await;
    fleet.restart_after_the_service_was_removed(&name).await;
    fleet.ticks().await;
    let now = fleet.status(passenger);
    assert_eq!(now.state, PassengerState::TimedOut, "{:?}", now.reason);
}

#[tokio::test]
async fn a_bus_that_is_cooling_down_still_cools_after_a_restart() {
    let mut fleet = fleet(&["w1"]);
    let passenger = fleet.submit();
    fleet.tick().await;
    fleet
        .backend
        .set_task(&fleet.name(passenger), TaskState::Starting, None);
    fleet.tick().await;
    let name = fleet.name(passenger);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).trip.number, 2);
    assert_eq!(fleet.status(passenger).state, PassengerState::Queued);
    fleet.restart_after_the_service_was_removed(&name).await;
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 1);
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
}

#[tokio::test]
async fn a_removal_that_was_doubtful_stays_open_after_a_restart_until_the_bus_answers() {
    let mut fleet = fleet(&["w1"]);
    let passenger = fleet.submit();
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    let name = fleet.name(passenger);
    fleet.backend.stick_removal(&name);
    fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
    fleet.ticks().await;
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.restart_after_the_service_was_removed(&name).await;
    fleet.ticks().await;
    let waiting = fleet.status(passenger);
    assert!(
        !waiting.state.is_settled(),
        "{:?} {:?}",
        waiting.state,
        waiting.reason
    );
    fleet.backend.set_availability("w1", Availability::Ready);
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::TimedOut);
}

#[tokio::test]
async fn a_requeue_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut fleet, passenger, name) = starting(&["w1", "w2"], QUEUE_TIMEOUT).await;
        fleet.clock.advance(PAST_START_TIMEOUT);
        fleet.killed(&name, kill).await;
        fleet.clock.advance(61_000);
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.trip.number, 2,
            "{kill:?}: {:?} {:?}",
            now.state, now.reason
        );
        assert_eq!(now.state, PassengerState::Running, "{kill:?}");
        assert_eq!(fleet.backend.creates(), 2, "{kill:?}");
    }
}

#[tokio::test]
async fn a_queue_timeout_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut fleet, passenger, name) = starting(&["w1"], SHORT_QUEUE_TIMEOUT).await;
        fleet.clock.advance(PAST_SHORT_QUEUE_TIMEOUT);
        fleet.killed(&name, kill).await;
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.state,
            PassengerState::TimedOut,
            "{kill:?}: {:?}",
            now.reason
        );
        assert_eq!(
            now.reason.as_deref(),
            Some("did not start within its queue timeout"),
            "{kill:?}"
        );
        assert_eq!(now.trip.number, 1, "{kill:?}");
    }
}

#[tokio::test]
async fn an_execution_timeout_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut fleet, passenger, name) = running(&["w1"]).await;
        fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
        fleet.killed(&name, kill).await;
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.state,
            PassengerState::TimedOut,
            "{kill:?}: {:?}",
            now.reason
        );
    }
}

#[tokio::test]
async fn an_unschedulable_stop_killed_at_any_point_is_finished_after_the_restart() {
    for kill in KILLS {
        let mut fleet = fleet(&["w1"]);
        let passenger = fleet.submit();
        fleet.tick().await;
        let name = fleet.name(passenger);
        fleet.backend.remove_bus("w1");
        fleet.backend.add_bus(
            "w1",
            ResourceRequest {
                nano_cpus: 500_000_000,
                memory_bytes: GIB / 2,
            },
        );
        fleet.backend.set_task(
            &name,
            TaskState::Pending(PendingReason::InsufficientResources),
            None,
        );
        fleet.killed(&name, kill).await;
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.state,
            PassengerState::Unschedulable,
            "{kill:?}: {:?}",
            now.reason
        );
    }
}

#[tokio::test]
async fn a_task_the_bus_refused_killed_at_any_point_of_its_stop_stays_an_infrastructure_failure() {
    for kill in KILLS {
        let (mut fleet, passenger, name) = running(&["w1"]).await;
        fleet.backend.set_task(&name, TaskState::Rejected, None);
        fleet.killed(&name, kill).await;
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.state,
            PassengerState::InfrastructureFailed,
            "{kill:?}: {:?}",
            now.reason
        );
    }
}

#[tokio::test]
async fn a_cancel_killed_at_any_point_of_its_stop_is_finished_after_the_restart() {
    for kill in KILLS {
        let (mut fleet, passenger, name) = running(&["w1"]).await;
        fleet.coordinator().cancel(&alice(), passenger).unwrap();
        fleet.killed(&name, kill).await;
        fleet.ticks().await;
        let now = fleet.status(passenger);
        assert_eq!(
            now.state,
            PassengerState::Cancelled,
            "{kill:?}: {:?}",
            now.reason
        );
    }
}

#[tokio::test]
async fn the_backend_is_told_again_after_a_restart_which_removals_are_doubtful() {
    let (mut fleet, passenger, name) = running(&["w1"]).await;
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
    fleet.ticks().await;
    assert_eq!(fleet.backend.doubtful_buses(&name), vec!["w1".to_string()]);
    fleet.restart();
    assert_eq!(fleet.backend.doubtful_buses(&name), vec!["w1".to_string()]);
    fleet.ticks().await;
    assert!(!fleet.status(passenger).state.is_settled());
    fleet.backend.set_availability("w1", Availability::Ready);
    fleet.ticks().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::TimedOut);
    assert!(fleet.backend.doubtful_buses(&name).is_empty());
}

#[tokio::test]
async fn a_draining_bus_does_not_hold_a_doubtful_removal_open() {
    let (mut fleet, passenger, name) = running(&["w1"]).await;
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
    fleet.ticks().await;
    fleet.restart();
    fleet.backend.set_availability("w1", Availability::Draining);
    fleet.ticks().await;
    let now = fleet.status(passenger);
    assert_eq!(now.state, PassengerState::TimedOut, "{:?}", now.reason);
    assert!(fleet.backend.doubtful_buses(&name).is_empty());
}

async fn commits_to_stop_past_the_deadline(passengers: usize) -> u64 {
    let fleet = fleet(&["w1"]);
    fleet.backend.remove_bus("w1");
    fleet.backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 64_000_000_000,
            memory_bytes: 128 * GIB,
        },
    );
    let ids: Vec<TicketId> = (0..passengers)
        .map(|i| fleet.submit_as(&format!("j{i}")))
        .collect();
    fleet.ticks().await;
    assert!(ids
        .iter()
        .all(|passenger| fleet.status(*passenger).state == PassengerState::Running));
    fleet.clock.advance(PAST_EXECUTION_TIMEOUT);
    let commits = fleet.commits_in_a_pass().await;
    for passenger in ids {
        assert_eq!(fleet.status(passenger).state, PassengerState::TimedOut);
    }
    commits
}

async fn commits_to_requeue(passengers: usize) -> u64 {
    let fleet = fleet(&["w1"]);
    fleet.backend.remove_bus("w1");
    fleet.backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 64_000_000_000,
            memory_bytes: 128 * GIB,
        },
    );
    let ids: Vec<TicketId> = (0..passengers)
        .map(|i| fleet.submit_as(&format!("j{i}")))
        .collect();
    fleet.tick().await;
    for passenger in &ids {
        fleet
            .backend
            .set_task(&fleet.name(*passenger), TaskState::Starting, None);
    }
    fleet.tick().await;
    fleet.clock.advance(PAST_START_TIMEOUT);
    let commits = fleet.commits_in_a_pass().await;
    for passenger in ids {
        let now = fleet.status(passenger);
        assert_eq!(
            (now.trip.number, now.state),
            (2, PassengerState::Queued),
            "{:?}",
            now.reason
        );
    }
    commits
}

#[tokio::test]
async fn stopping_passengers_past_their_deadline_costs_the_same_commits_however_many_there_are() {
    let one = commits_to_stop_past_the_deadline(1).await;
    let eight = commits_to_stop_past_the_deadline(8).await;
    assert_eq!(
        eight, one,
        "stopping 8 passengers costs more commits than stopping 1"
    );
    assert!(eight <= 3, "{eight} commits to stop 8 passengers");
}

#[tokio::test]
async fn requeueing_passengers_that_never_started_costs_the_same_commits_however_many_there_are() {
    let one = commits_to_requeue(1).await;
    let eight = commits_to_requeue(8).await;
    assert_eq!(
        eight, one,
        "requeueing 8 passengers costs more commits than requeueing 1"
    );
    assert!(eight <= 4, "{eight} commits to requeue 8 passengers");
}

async fn racing_a_requeue(
    cancel: impl AsyncFnOnce(&Fleet, TicketId),
) -> busfactory_depot_core::PassengerStatus {
    let (fleet, passenger, name) = starting(&["w1", "w2"], QUEUE_TIMEOUT).await;
    fleet.clock.advance(PAST_START_TIMEOUT);
    fleet.backend.halt_after_removing(&name);
    let coordinator = fleet.coordinator().clone();
    let pass = tokio::spawn(async move { coordinator.reconcile().await });
    while fleet.backend.has_service(&name) {
        tokio::task::yield_now().await;
    }
    cancel(&fleet, passenger).await;
    fleet.backend.resume_removals();
    pass.await.unwrap().unwrap();
    fleet.ticks().await;
    fleet.status(passenger)
}

#[tokio::test]
async fn a_cancel_that_arrives_while_a_requeue_is_stopped_is_not_brought_back() {
    let now = racing_a_requeue(async |fleet, passenger| {
        fleet.coordinator().cancel(&alice(), passenger).unwrap();
    })
    .await;
    assert_eq!(
        (now.trip.number, now.state),
        (1, PassengerState::Cancelled),
        "{:?}",
        now.reason
    );
}

#[tokio::test]
async fn a_forced_cancel_that_finishes_a_requeue_first_is_not_brought_back() {
    let now = racing_a_requeue(async |fleet, passenger| {
        fleet
            .coordinator()
            .cancel_force(&alice(), passenger)
            .await
            .unwrap();
    })
    .await;
    assert_eq!(
        (now.trip.number, now.state),
        (1, PassengerState::Cancelled),
        "{:?}",
        now.reason
    );
}
