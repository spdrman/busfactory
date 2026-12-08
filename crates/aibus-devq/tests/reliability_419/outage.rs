//! The manager goes away, a worker is lost, status goes stale.

use std::collections::BTreeSet;

use aibus_devq_core::backend::{Backend, TaskState};
use aibus_devq_core::{ErrorCode, JobState};

use super::invariants::History;
use super::{operator, pool};

#[tokio::test]
async fn a_manager_outage_places_nothing_and_concludes_nothing() {
    let pool = pool();
    let mut history = History::default();
    let (done, dropped, waiting) = (pool.submit("a"), pool.submit("b"), pool.submit("c"));
    pool.tick(2).await;
    assert_eq!(pool.state(waiting), JobState::PendingCapacity);
    pool.look(&mut history).await;

    pool.chaos.set_down(true);
    // The command ends and a cancel arrives while nobody can ask the manager.
    pool.fake.finish(&pool.name(done), 0);
    let asked = pool.coordinator.cancel(&operator(), dropped).unwrap();
    assert_eq!(asked.state, JobState::CancelRequested);
    let late = pool.submit("d");
    pool.tick(3).await;
    pool.look(&mut history).await;
    assert!(!pool.coordinator.health().backend_healthy);
    assert!(!pool.coordinator.workers().await.backend_healthy);
    assert_eq!(pool.state(done), JobState::Running);
    assert_eq!(pool.state(dropped), JobState::CancelRequested);
    assert_eq!(pool.state(late), JobState::Queued);
    assert_eq!(pool.fake.creates(), 3);

    pool.chaos.set_down(false);
    pool.tick(3).await;
    pool.look(&mut history).await;
    assert_eq!(pool.state(done), JobState::Succeeded);
    assert_eq!(pool.state(dropped), JobState::Cancelled);
    assert_eq!(pool.state(waiting), JobState::Running);
    assert_eq!(pool.state(late), JobState::Running);
    assert_eq!(pool.fake.creates(), 4);
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn a_lost_worker_is_unknown_until_somebody_retries() {
    let pool = pool();
    let mut history = History::default();
    let job = pool.submit("a");
    let first = pool.name(job);
    pool.tick(2).await;
    pool.look(&mut history).await;
    pool.fake.set_task(&first, TaskState::Orphaned, None);
    pool.tick(2).await;
    pool.clock.advance(600_000);
    pool.tick(3).await;
    pool.look(&mut history).await;
    assert_eq!(pool.state(job), JobState::OutcomeUnknown);
    assert_eq!(pool.fake.creates(), 1);

    let refused = pool.coordinator.retry(&operator(), job, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RetryNeedsAcknowledge);
    pool.coordinator.retry(&operator(), job, true).unwrap();
    history.retried(job);
    pool.tick(3).await;
    pool.look(&mut history).await;
    assert_eq!(pool.state(job), JobState::Running);
    assert_eq!(pool.fake.creates(), 2);
    // The replaced attempt's service is cleared away.
    assert!(pool.fake.inspect(&first).await.unwrap().is_none());
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn stale_status_delays_a_result_and_never_invents_one() {
    let pool = pool();
    let mut history = History::default();
    let job = pool.submit("a");
    let name = pool.name(job);
    pool.tick(2).await;
    pool.chaos.set_stale(true);
    pool.fake.finish(&name, 1);
    pool.tick(3).await;
    pool.look(&mut history).await;
    assert_eq!(pool.state(job), JobState::Running);
    pool.chaos.set_stale(false);
    pool.tick(2).await;
    pool.look(&mut history).await;
    assert_eq!(pool.state(job), JobState::Failed);
    assert_eq!(
        pool.status(job).attempt.outcome.unwrap().command_exit_code,
        Some(1)
    );
    assert_eq!(history.violations, BTreeSet::new());
}

#[tokio::test]
async fn a_cancelled_pending_job_never_runs() {
    let pool = pool();
    let held = [pool.submit("a"), pool.submit("b")];
    let waiting = pool.submit("c");
    let name = pool.name(waiting);
    pool.tick(2).await;
    assert_eq!(pool.state(waiting), JobState::PendingCapacity);
    pool.coordinator.cancel(&operator(), waiting).unwrap();
    pool.tick(2).await;
    assert_eq!(pool.state(waiting), JobState::Cancelled);
    for job in held {
        pool.fake.finish(&pool.name(job), 0);
    }
    pool.tick(3).await;
    assert!(pool.fake.inspect(&name).await.unwrap().is_none());
    assert_eq!(pool.chaos.creates_of(&name), 1);
    assert_eq!(pool.state(waiting), JobState::Cancelled);
}
