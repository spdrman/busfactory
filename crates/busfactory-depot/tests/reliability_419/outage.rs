//! The manager goes away, a bus is lost, status goes stale.

use std::collections::BTreeSet;

use busfactory_depot_core::backend::{Backend, TaskState};
use busfactory_depot_core::{ErrorCode, PassengerState};

use super::invariants::History;
use super::{fleet, fleet_with, operator, size};

#[tokio::test]
async fn a_manager_outage_places_nothing_and_concludes_nothing() {
    let fleet = fleet();
    let mut history = History::default();
    let (done, dropped, waiting) = (fleet.submit("a"), fleet.submit("b"), fleet.submit("c"));
    fleet.tick(2).await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    fleet.look(&mut history).await;

    fleet.chaos.set_down(true);
    // The command ends and a cancel arrives while nobody can ask the manager.
    fleet.fake.finish(&fleet.name(done), 0);
    let asked = fleet.coordinator.cancel(&operator(), dropped).unwrap();
    assert_eq!(asked.state, PassengerState::CancelRequested);
    let late = fleet.submit("d");
    fleet.tick(3).await;
    fleet.look(&mut history).await;
    assert!(!fleet.coordinator.health().backend_healthy);
    assert!(!fleet.coordinator.buses().await.backend_healthy);
    assert_eq!(fleet.state(done), PassengerState::Running);
    assert_eq!(fleet.state(dropped), PassengerState::CancelRequested);
    assert_eq!(fleet.state(late), PassengerState::Queued);
    assert_eq!(fleet.fake.creates(), 2);

    fleet.chaos.set_down(false);
    fleet.tick(3).await;
    fleet.look(&mut history).await;
    assert_eq!(fleet.state(done), PassengerState::Succeeded);
    assert_eq!(fleet.state(dropped), PassengerState::Cancelled);
    assert_eq!(fleet.state(waiting), PassengerState::Running);
    assert_eq!(fleet.state(late), PassengerState::Running);
    assert_eq!(fleet.fake.creates(), 4);
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn a_lost_bus_is_unknown_until_somebody_retries() {
    let fleet = fleet();
    let mut history = History::default();
    let passenger = fleet.submit("a");
    let first = fleet.name(passenger);
    fleet.tick(2).await;
    fleet.look(&mut history).await;
    fleet.fake.set_task(&first, TaskState::Orphaned, None);
    fleet.tick(2).await;
    fleet.clock.advance(600_000);
    fleet.tick(3).await;
    fleet.look(&mut history).await;
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
    assert_eq!(fleet.fake.creates(), 1);

    let refused = fleet
        .coordinator
        .retry(&operator(), passenger, false)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::RetryNeedsAcknowledge);
    fleet
        .coordinator
        .retry(&operator(), passenger, true)
        .unwrap();
    history.retried(passenger);
    fleet.tick(3).await;
    fleet.look(&mut history).await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.fake.creates(), 2);
    // The replaced trip's service is cleared away.
    assert!(fleet.fake.inspect(&first).await.unwrap().is_none());
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn stale_status_delays_a_result_and_never_invents_one() {
    let fleet = fleet();
    let mut history = History::default();
    let passenger = fleet.submit("a");
    let name = fleet.name(passenger);
    fleet.tick(2).await;
    fleet.chaos.set_stale(true);
    fleet.fake.finish(&name, 1);
    fleet.tick(3).await;
    fleet.look(&mut history).await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    fleet.chaos.set_stale(false);
    fleet.tick(2).await;
    fleet.look(&mut history).await;
    assert_eq!(fleet.state(passenger), PassengerState::Failed);
    assert_eq!(
        fleet
            .status(passenger)
            .trip
            .outcome
            .unwrap()
            .command_exit_code,
        Some(1)
    );
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn a_cancelled_pending_passenger_never_runs() {
    let fleet = fleet();
    let held = [fleet.submit("a"), fleet.submit("b")];
    let waiting = fleet.submit("c");
    let name = fleet.name(waiting);
    fleet.tick(2).await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    fleet.coordinator.cancel(&operator(), waiting).unwrap();
    fleet.tick(2).await;
    assert_eq!(fleet.state(waiting), PassengerState::Cancelled);
    for passenger in held {
        fleet.fake.finish(&fleet.name(passenger), 0);
    }
    fleet.tick(3).await;
    assert!(fleet.fake.inspect(&name).await.unwrap().is_none());
    assert_eq!(fleet.chaos.creates_of(&name), 0);
    assert_eq!(fleet.state(waiting), PassengerState::Cancelled);
}

/// More unknown passengers than the fleet has dispatch slots (32 by default). Their services are gone, so
/// they hold nothing, across a restart too, and nothing runs them again.
#[tokio::test]
async fn unknown_passengers_whose_service_is_gone_hold_no_dispatch_slot() {
    let fleet = fleet();
    let unknown: Vec<_> = (0..33)
        .map(|i| fleet.submit(&format!("gone-{i}")))
        .collect();
    for passenger in &unknown {
        fleet.tick(2).await;
        fleet.fake.remove(&fleet.name(*passenger)).await.unwrap();
    }
    fleet.tick(3).await;
    let fleet = fleet.restart();
    let next = fleet.submit("next");
    fleet.tick(3).await;
    assert_eq!(fleet.state(next), PassengerState::Running);
    for passenger in &unknown {
        assert_eq!(fleet.state(*passenger), PassengerState::OutcomeUnknown);
    }
    assert_eq!(fleet.fake.creates(), 34);
    // Still unknown, so running it again still has to be acknowledged.
    let refused = fleet.coordinator.retry(&operator(), unknown[0], false);
    assert_eq!(refused.unwrap_err().code, ErrorCode::RetryNeedsAcknowledge);
}

#[tokio::test]
async fn unknown_passengers_with_nothing_left_do_not_fill_the_accepted_passengers_limit() {
    let fleet = fleet_with(&[("a", size(2, 8))], |c| {
        c.fleet.max_accepted_passengers = 1
    });
    let passenger = fleet.submit("a");
    fleet.tick(2).await;
    fleet.fake.remove(&fleet.name(passenger)).await.unwrap();
    fleet.tick(3).await;
    assert_eq!(fleet.state(passenger), PassengerState::OutcomeUnknown);
    fleet.submit("b");
}

/// The other half: while the manager still holds the service, the container may be running, so the
/// slot stays taken.
#[tokio::test]
async fn an_unknown_passenger_that_may_still_run_keeps_its_slot() {
    let fleet = fleet_with(&[("a", size(2, 8))], |c| {
        c.fleet.max_outstanding_services = 1
    });
    let lost = fleet.submit("a");
    fleet.tick(2).await;
    fleet
        .fake
        .set_task(&fleet.name(lost), TaskState::Orphaned, None);
    let next = fleet.submit("b");
    fleet.tick(4).await;
    assert_eq!(fleet.state(lost), PassengerState::OutcomeUnknown);
    assert_eq!(fleet.state(next), PassengerState::Queued);
}
