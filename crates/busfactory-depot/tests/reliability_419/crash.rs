//! The coordinator dies at each side effect and a new one opens the same journal and fleet.

use std::collections::BTreeSet;

use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::{OutcomeKind, PassengerState};

use super::invariants::History;
use super::{fleet, operator, Fleet};
use busfactory_depot_conformance::chaos::Point;

/// Reconciles until a call hangs at `point`, then kills the coordinator there.
async fn die_at(fleet: Fleet, point: Point) -> Fleet {
    fleet.chaos.hang_at(Some(point));
    let coordinator = fleet.coordinator.clone();
    let running = tokio::spawn(async move {
        loop {
            let _ = coordinator.reconcile().await;
            tokio::task::yield_now().await;
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), fleet.chaos.hung())
        .await
        .unwrap_or_else(|_| panic!("nothing ever got to {point:?}"));
    running.abort();
    let _ = running.await;
    fleet.restart()
}

#[tokio::test]
async fn a_kill_at_any_side_effect_neither_loses_a_passenger_nor_runs_it_twice() {
    for point in [
        Point::BeforeCreate,
        Point::AfterCreate,
        Point::Logs,
        Point::BeforeRemove,
        Point::AfterRemove,
    ] {
        let mut fleet = fleet();
        let mut history = History::default();
        let passenger = fleet.submit("a");
        let name = fleet.name(passenger);
        fleet.look(&mut history).await;
        if matches!(point, Point::BeforeCreate | Point::AfterCreate) {
            fleet = die_at(fleet, point).await;
            fleet.tick(2).await;
            fleet.fake.push_log(&name, "once\n");
            fleet.fake.finish(&name, 0);
        } else {
            fleet.tick(2).await;
            fleet.look(&mut history).await;
            fleet.fake.push_log(&name, "once\n");
            fleet.fake.finish(&name, 0);
            fleet = die_at(fleet, point).await;
        }
        fleet.look(&mut history).await;
        fleet.tick(3).await;
        fleet.look(&mut history).await;

        assert_eq!(history.violations, BTreeSet::new(), "{point:?}");
        assert_eq!(
            fleet.state(passenger),
            PassengerState::Succeeded,
            "{point:?}"
        );
        assert_eq!(fleet.chaos.creates_of(&name), 1, "{point:?}");
        assert!(
            fleet.fake.list_owned().await.unwrap().is_empty(),
            "{point:?}"
        );
        let page = fleet
            .coordinator
            .logs(&operator(), passenger, 0, 1024)
            .await
            .unwrap();
        let output: String = page.chunks.iter().map(|c| c.data.as_str()).collect();
        assert_eq!(output, "once\n", "{point:?}");
        assert!(page.eof, "{point:?}");
    }
}

#[tokio::test]
async fn a_kill_in_the_middle_of_a_cancel_still_ends_cancelled() {
    for point in [Point::BeforeRemove, Point::AfterRemove] {
        let fleet = fleet();
        let passenger = fleet.submit("a");
        let name = fleet.name(passenger);
        fleet.tick(2).await;
        fleet.coordinator.cancel(&operator(), passenger).unwrap();
        let fleet = die_at(fleet, point).await;
        assert_eq!(
            fleet.state(passenger),
            PassengerState::CancelRequested,
            "{point:?}"
        );
        fleet.tick(2).await;
        assert_eq!(
            fleet.state(passenger),
            PassengerState::Cancelled,
            "{point:?}"
        );
        assert_eq!(fleet.chaos.creates_of(&name), 1, "{point:?}");
        assert!(
            fleet.fake.list_owned().await.unwrap().is_empty(),
            "{point:?}"
        );
    }
}

#[tokio::test]
async fn a_kill_after_a_deadline_stop_finishes_as_timed_out_and_is_not_run_again() {
    let fleet = fleet();
    let passenger = fleet.submit("a");
    let name = fleet.name(passenger);
    fleet.tick(2).await;
    fleet.clock.advance(3_600_000);
    let fleet = die_at(fleet, Point::AfterRemove).await;
    fleet.tick(3).await;
    assert_eq!(fleet.state(passenger), PassengerState::TimedOut);
    assert_eq!(fleet.chaos.creates_of(&name), 1);
    let outcome = fleet.status(passenger).trip.outcome.unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::TimedOut);
}

#[tokio::test]
async fn one_service_that_will_not_go_does_not_stop_the_queue() {
    let fleet = fleet();
    let first = fleet.submit("a");
    let name = fleet.name(first);
    fleet.tick(2).await;
    fleet.chaos.refuse_removal_of(Some(name.clone()));
    fleet.fake.finish(&name, 0);
    fleet.tick(2).await;
    assert_eq!(fleet.state(first), PassengerState::Succeeded);
    let second = fleet.submit("b");
    fleet.tick(3).await;
    assert_eq!(fleet.state(second), PassengerState::Running);
    // Once it can go, it goes.
    fleet.chaos.refuse_removal_of(None);
    fleet.clock.advance(61_000);
    fleet.tick(2).await;
    assert!(fleet.fake.inspect(&name).await.unwrap().is_none());
}
