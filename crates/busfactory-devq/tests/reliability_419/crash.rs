//! The coordinator dies at each side effect and a new one opens the same journal and pool.

use std::collections::BTreeSet;

use busfactory_devq_core::backend::Backend;
use busfactory_devq_core::{JobState, OutcomeKind};

use super::chaos::Point;
use super::invariants::History;
use super::{operator, pool, Pool};

/// Reconciles until a call hangs at `point`, then kills the coordinator there.
async fn die_at(pool: Pool, point: Point) -> Pool {
    pool.chaos.hang_at(Some(point));
    let coordinator = pool.coordinator.clone();
    let running = tokio::spawn(async move {
        loop {
            let _ = coordinator.reconcile().await;
            tokio::task::yield_now().await;
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), pool.chaos.hung())
        .await
        .unwrap_or_else(|_| panic!("nothing ever got to {point:?}"));
    running.abort();
    let _ = running.await;
    pool.restart()
}

#[tokio::test]
async fn a_kill_at_any_side_effect_neither_loses_a_job_nor_runs_it_twice() {
    for point in [
        Point::BeforeCreate,
        Point::AfterCreate,
        Point::Logs,
        Point::BeforeRemove,
        Point::AfterRemove,
    ] {
        let mut pool = pool();
        let mut history = History::default();
        let job = pool.submit("a");
        let name = pool.name(job);
        pool.look(&mut history).await;
        if matches!(point, Point::BeforeCreate | Point::AfterCreate) {
            pool = die_at(pool, point).await;
            pool.tick(2).await;
            pool.fake.push_log(&name, "once\n");
            pool.fake.finish(&name, 0);
        } else {
            pool.tick(2).await;
            pool.look(&mut history).await;
            pool.fake.push_log(&name, "once\n");
            pool.fake.finish(&name, 0);
            pool = die_at(pool, point).await;
        }
        pool.look(&mut history).await;
        pool.tick(3).await;
        pool.look(&mut history).await;

        assert_eq!(history.violations, BTreeSet::new(), "{point:?}");
        assert_eq!(pool.state(job), JobState::Succeeded, "{point:?}");
        assert_eq!(pool.chaos.creates_of(&name), 1, "{point:?}");
        assert!(
            pool.fake.list_owned().await.unwrap().is_empty(),
            "{point:?}"
        );
        let page = pool
            .coordinator
            .logs(&operator(), job, 0, 1024)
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
        let pool = pool();
        let job = pool.submit("a");
        let name = pool.name(job);
        pool.tick(2).await;
        pool.coordinator.cancel(&operator(), job).unwrap();
        let pool = die_at(pool, point).await;
        assert_eq!(pool.state(job), JobState::CancelRequested, "{point:?}");
        pool.tick(2).await;
        assert_eq!(pool.state(job), JobState::Cancelled, "{point:?}");
        assert_eq!(pool.chaos.creates_of(&name), 1, "{point:?}");
        assert!(
            pool.fake.list_owned().await.unwrap().is_empty(),
            "{point:?}"
        );
    }
}

/// The one case where the journal cannot say what happened: the stop went through and nothing was
/// written down. It has to read as unknown, never as success, and never run again by itself.
#[tokio::test]
async fn a_kill_after_a_deadline_stop_is_unknown_and_not_run_again() {
    let pool = pool();
    let job = pool.submit("a");
    let name = pool.name(job);
    pool.tick(2).await;
    pool.clock.advance(3_600_000);
    let pool = die_at(pool, Point::AfterRemove).await;
    pool.tick(3).await;
    assert_eq!(pool.state(job), JobState::OutcomeUnknown);
    assert_eq!(pool.chaos.creates_of(&name), 1);
    let outcome = pool.status(job).attempt.outcome;
    assert!(outcome.is_none_or(|o| o.outcome != OutcomeKind::Succeeded));
}

#[tokio::test]
async fn one_service_that_will_not_go_does_not_stop_the_queue() {
    let pool = pool();
    let first = pool.submit("a");
    let name = pool.name(first);
    pool.tick(2).await;
    pool.chaos.refuse_removal_of(Some(name.clone()));
    pool.fake.finish(&name, 0);
    pool.tick(2).await;
    assert_eq!(pool.state(first), JobState::Succeeded);
    let second = pool.submit("b");
    pool.tick(3).await;
    assert_eq!(pool.state(second), JobState::Running);
    // Once it can go, it goes.
    pool.chaos.refuse_removal_of(None);
    pool.clock.advance(61_000);
    pool.tick(2).await;
    assert!(pool.fake.inspect(&name).await.unwrap().is_none());
}
