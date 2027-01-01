mod common;

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::{Error, Journal};
use common::*;

fn settled(evidence: Evidence) -> (tempfile::TempDir, Journal, Job, uuid::Uuid, Receipt) {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal.sqlite")).unwrap();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    let attempt = id(101);
    journal
        .record_intent(job.job_id, attempt, &intent_local())
        .unwrap();
    journal.confirm_launch(attempt, &launch_at(2_500)).unwrap();
    let receipt = journal.close(attempt, 9_000, &evidence).unwrap();
    (dir, journal, job, attempt, receipt)
}

#[test]
fn a_settled_attempt_can_be_held_and_the_job_then_reads_held_917() {
    let (_dir, mut journal, job, attempt, first) = settled(succeeded());
    assert_eq!(journal.status(job.job_id).unwrap().phase, JobPhase::Settled);
    let held = journal.hold(attempt, 9_500, &unknown()).unwrap();
    assert_eq!(held.revision, 2);
    assert_eq!(held.previous_digest, first.digest);
    assert_eq!(held.outcome.class, OutcomeClass::Unknown);
    let status = journal.status(job.job_id).unwrap();
    assert_eq!(
        (status.phase, status.last_class),
        (JobPhase::Held, Some(OutcomeClass::Unknown))
    );
    assert_eq!(journal.held_jobs().unwrap(), vec![job.job_id]);
    assert!(journal.attempt(attempt).unwrap().held);
    assert_eq!(journal.tally().unwrap().held, 1);
    assert!(journal.check().unwrap().is_empty());
    assert!(matches!(
        journal.record_intent(job.job_id, id(200), &intent_local()),
        Err(Error::State(_))
    ));
}

#[test]
fn a_held_attempt_can_still_be_resolved_917() {
    let (_dir, mut journal, job, attempt, _) = settled(command_failed(3));
    journal.hold(attempt, 9_500, &unknown()).unwrap();
    let resolved = journal.resolve(attempt, 9_900, &succeeded()).unwrap();
    assert_eq!(resolved.revision, 3);
    assert_eq!(journal.status(job.job_id).unwrap().phase, JobPhase::Settled);
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn a_hold_needs_a_settled_attempt_and_an_unknown_outcome_917() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal.sqlite")).unwrap();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    journal
        .record_intent(job.job_id, id(101), &intent_local())
        .unwrap();
    journal.confirm_launch(id(101), &launch_at(2_500)).unwrap();
    assert!(matches!(
        journal.hold(id(101), 9_500, &unknown()),
        Err(Error::State(_))
    ));
    journal.close(id(101), 9_000, &succeeded()).unwrap();
    assert!(matches!(
        journal.hold(id(101), 9_500, &succeeded()),
        Err(Error::State(_))
    ));
    journal.hold(id(101), 9_500, &unknown()).unwrap();
    assert!(matches!(
        journal.hold(id(101), 9_600, &unknown()),
        Err(Error::State(_))
    ));
    assert_eq!(journal.receipts(id(101)).unwrap().len(), 2);
}
