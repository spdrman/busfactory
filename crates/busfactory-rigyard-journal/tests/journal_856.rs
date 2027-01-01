mod common;

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::{Error, Journal};
use common::*;
use rusqlite::Connection;

fn open() -> (tempfile::TempDir, std::path::PathBuf, Journal) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let journal = Journal::open(&path).unwrap();
    (dir, path, journal)
}

fn running(journal: &mut Journal, key: &str, n: u128) -> (Job, uuid::Uuid) {
    let job = job_with(key, n);
    journal.submit(&job).unwrap();
    let attempt = id(100 + n);
    journal
        .record_intent(job.job_id, attempt, &intent_local())
        .unwrap();
    journal.confirm_launch(attempt, &launch_at(2_500)).unwrap();
    (job, attempt)
}

#[test]
fn submit_is_idempotent_by_principal_and_key_and_refuses_other_content() {
    let (_dir, _path, mut journal) = open();
    let job = job_with("k", 1);
    let first = journal.submit(&job).unwrap();
    assert!(first.created);
    let mut again = job.clone();
    again.job_id = id(99);
    again.submitted_ms += 5;
    let second = journal.submit(&again).unwrap();
    assert!(!second.created);
    assert_eq!(second.job_id, job.job_id);
    assert_eq!(journal.tally().unwrap().jobs, 1);
    let mut different = job.clone();
    different.command.argv = vec!["false".into()];
    assert!(matches!(
        journal.submit(&different),
        Err(Error::Conflict(_))
    ));
    let mut other_principal = job.clone();
    other_principal.job_id = id(98);
    other_principal.principal.name = "carol".into();
    assert!(journal.submit(&other_principal).unwrap().created);
}

#[test]
fn invalid_jobs_are_refused_before_anything_is_written() {
    let (_dir, _path, mut journal) = open();
    let mut empty_argv = job_with("a", 1);
    empty_argv.command.argv.clear();
    let mut lane_without_wave = job_with("b", 2);
    lane_without_wave.lane = Some("lane".into());
    let mut leaky_env = job_with("c", 3);
    leaky_env.env = vec![EnvEntry {
        name: "TOKEN".into(),
        value: Some("secret".into()),
        redacted: true,
    }];
    let mut digestless = job_with("d", 4);
    digestless.input.kind = InputKind::Tree;
    for job in [empty_argv, lane_without_wave, leaky_env, digestless] {
        assert!(
            matches!(journal.submit(&job), Err(Error::Invalid(_))),
            "{}",
            job.idempotency_key
        );
    }
    assert_eq!(journal.tally().unwrap().jobs, 0);
}

#[test]
fn what_was_written_is_what_a_reload_reads() {
    let (_dir, path, mut journal) = open();
    let (job, attempt) = running(&mut journal, "k", 1);
    journal.close(attempt, 9_500, &succeeded()).unwrap();
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.job(job.job_id).unwrap(), Some(job.clone()));
    let attempts = journal.attempts(job.job_id).unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].intent, intent_local());
    assert_eq!(
        attempts[0]
            .intent
            .host_limit
            .as_ref()
            .unwrap()
            .limit_in_force,
        2
    );
    assert_eq!(attempts[0].launch, Some(launch_at(2_500)));
    let receipts = journal.receipts(attempt).unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Succeeded);
    assert_eq!(receipts[0].timings.submitted_ms, job.submitted_ms);
    assert_eq!(receipts[0].launch, Some(launch_at(2_500)));
    assert_eq!(journal.status(job.job_id).unwrap().phase, JobPhase::Settled);
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn the_dispatch_intent_is_a_stored_phase_before_any_launch() {
    let (_dir, path, mut journal) = open();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    assert_eq!(journal.status(job.job_id).unwrap().phase, JobPhase::Queued);
    let written = journal
        .record_intent(job.job_id, id(101), &intent_local())
        .unwrap();
    assert_eq!(
        (written.phase, written.number, written.launch.is_none()),
        (AttemptPhase::IntentWritten, 1, true)
    );
    assert_eq!(
        journal.status(job.job_id).unwrap().phase,
        JobPhase::Dispatching
    );
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.attempt(id(101)).unwrap().intent, intent_local());
    assert_eq!(
        journal.attempt(id(101)).unwrap().phase,
        AttemptPhase::IntentWritten
    );
}

#[test]
fn an_attempt_needs_a_job_a_valid_intent_and_a_free_job() {
    let (_dir, _path, mut journal) = open();
    assert!(matches!(
        journal.record_intent(id(7), id(107), &intent_local()),
        Err(Error::NotFound(_))
    ));
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    let mut nameless = intent_local();
    nameless.target.name.clear();
    assert!(matches!(
        journal.record_intent(job.job_id, id(101), &nameless),
        Err(Error::Invalid(_))
    ));
    journal
        .record_intent(job.job_id, id(101), &intent_local())
        .unwrap();
    assert!(matches!(
        journal.record_intent(job.job_id, id(102), &intent_offrig()),
        Err(Error::State(_))
    ));
    let mut imported = job_with("imported", 2);
    imported.imported_from = Some("depot:test/abc".into());
    journal.submit(&imported).unwrap();
    assert!(matches!(
        journal.record_intent(imported.job_id, id(103), &intent_local()),
        Err(Error::State(_))
    ));
}

#[test]
fn a_launch_is_confirmed_once_and_an_unlaunched_attempt_cannot_succeed() {
    let (_dir, _path, mut journal) = open();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    journal
        .record_intent(job.job_id, id(101), &intent_local())
        .unwrap();
    assert!(matches!(
        journal.close(id(101), 9_000, &succeeded()),
        Err(Error::State(_))
    ));
    assert_eq!(
        journal.attempt(id(101)).unwrap().phase,
        AttemptPhase::IntentWritten
    );
    journal.confirm_launch(id(101), &launch_at(2_500)).unwrap();
    assert!(matches!(
        journal.confirm_launch(id(101), &launch_at(2_600)),
        Err(Error::State(_))
    ));
    journal.close(id(101), 9_000, &succeeded()).unwrap();
    assert!(matches!(
        journal.close(id(101), 9_001, &succeeded()),
        Err(Error::State(_))
    ));
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn an_end_that_is_not_proven_is_refused_and_leaves_the_attempt_open() {
    let (_dir, _path, mut journal) = open();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    journal
        .record_intent(job.job_id, id(101), &intent_offrig())
        .unwrap();
    journal.confirm_launch(id(101), &launch_at(2_500)).unwrap();
    let reaped = evidence(outcome(
        OutcomeClass::Succeeded,
        EndEvidence::LocalChildReaped,
        Some(0),
        None,
    ));
    assert!(matches!(
        journal.close(id(101), 9_000, &reaped),
        Err(Error::Invalid(_))
    ));
    let bare = evidence(outcome(
        OutcomeClass::CommandFailed,
        EndEvidence::None,
        Some(137),
        None,
    ));
    assert!(matches!(
        journal.close(id(101), 9_000, &bare),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        journal.attempt(id(101)).unwrap().phase,
        AttemptPhase::LaunchConfirmed
    );
    assert!(journal.receipts(id(101)).unwrap().is_empty());
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn an_unknown_outcome_is_kept_apart_and_holds_the_job() {
    let (_dir, _path, mut journal) = open();
    let (job, attempt) = running(&mut journal, "k", 1);
    let mut lost = unknown();
    lost.outcome.unknown_reason = Some(UnknownReason::ClientLost);
    let receipt = journal.close(attempt, 9_000, &lost).unwrap();
    assert_eq!(receipt.outcome.class, OutcomeClass::Unknown);
    assert_eq!(
        receipt.outcome.unknown_reason,
        Some(UnknownReason::ClientLost)
    );
    assert_eq!(receipt.outcome.end_evidence, EndEvidence::None);
    let status = journal.status(job.job_id).unwrap();
    assert_eq!(
        (status.phase, status.last_class),
        (JobPhase::Held, Some(OutcomeClass::Unknown))
    );
    assert_eq!(journal.held_jobs().unwrap(), vec![job.job_id]);
    assert!(journal.attempt(attempt).unwrap().held);
    assert!(matches!(
        journal.record_intent(job.job_id, id(200), &intent_local()),
        Err(Error::State(_))
    ));
    let tally = journal.tally().unwrap();
    assert_eq!((tally.held, tally.by_class.get("unknown")), (1, Some(&1)));
    assert!(
        !tally.by_class.contains_key("succeeded") && !tally.by_class.contains_key("command_failed")
    );
}

#[test]
fn resolving_appends_a_revision_and_never_rewrites_the_first_receipt() {
    let (_dir, path, mut journal) = open();
    let (job, attempt) = running(&mut journal, "k", 1);
    let first = journal.close(attempt, 9_000, &unknown()).unwrap();
    let stored: String = Connection::open(&path)
        .unwrap()
        .query_row("SELECT body FROM receipts WHERE revision = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(matches!(
        journal.resolve(id(404), 9_100, &succeeded()),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        journal.resolve(attempt, 9_100, &unknown()),
        Err(Error::State(_))
    ));
    let second = journal.resolve(attempt, 9_100, &succeeded()).unwrap();
    assert_eq!(second.revision, 2);
    assert_eq!(second.previous_digest, first.digest);
    assert_eq!(second.outcome.class, OutcomeClass::Succeeded);
    let after: String = Connection::open(&path)
        .unwrap()
        .query_row("SELECT body FROM receipts WHERE revision = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, after);
    assert!(matches!(
        journal.resolve(attempt, 9_200, &succeeded()),
        Err(Error::State(_))
    ));
    assert_eq!(journal.status(job.job_id).unwrap().phase, JobPhase::Settled);
    assert!(journal.held_jobs().unwrap().is_empty());
    let next = journal
        .record_intent(job.job_id, id(300), &intent_local())
        .unwrap();
    assert_eq!(next.number, 2);
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn a_resolution_that_claims_never_started_needs_proof() {
    let (_dir, _path, mut journal) = open();
    let (_job, attempt) = running(&mut journal, "k", 1);
    journal.close(attempt, 9_000, &unknown()).unwrap();
    let weak = evidence(outcome(
        OutcomeClass::Rejected,
        EndEvidence::LocalChildReaped,
        None,
        None,
    ));
    assert!(matches!(
        journal.resolve(attempt, 9_100, &weak),
        Err(Error::Invalid(_))
    ));
    assert!(journal.resolve(attempt, 9_100, &rejected()).is_ok());
}

#[test]
fn recovery_turns_every_open_attempt_into_unknown_exactly_once() {
    let (_dir, path, mut journal) = open();
    let (launched_job, launched) = running(&mut journal, "a", 1);
    let written_job = job_with("b", 2);
    journal.submit(&written_job).unwrap();
    journal
        .record_intent(written_job.job_id, id(102), &intent_local())
        .unwrap();
    let (done_job, done) = running(&mut journal, "c", 3);
    journal.close(done, 9_000, &succeeded()).unwrap();
    drop(journal);
    let mut journal = Journal::open(&path).unwrap();
    assert!(journal.check().unwrap().is_empty());
    let mut held = journal.recover(10_000).unwrap();
    held.sort();
    assert_eq!(held, vec![launched, id(102)]);
    for attempt in held {
        let receipts = journal.receipts(attempt).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].outcome.class, OutcomeClass::Unknown);
        assert_eq!(
            receipts[0].outcome.unknown_reason,
            Some(UnknownReason::CrashRecovery)
        );
        assert_eq!(receipts[0].outcome.end_evidence, EndEvidence::None);
        assert!(journal.attempt(attempt).unwrap().held);
    }
    assert_eq!(
        journal.status(launched_job.job_id).unwrap().phase,
        JobPhase::Held
    );
    assert_eq!(
        journal.status(written_job.job_id).unwrap().phase,
        JobPhase::Held
    );
    assert_eq!(
        journal.status(done_job.job_id).unwrap().last_class,
        Some(OutcomeClass::Succeeded)
    );
    assert!(journal.recover(10_001).unwrap().is_empty());
    assert_eq!(journal.tally().unwrap().receipts, 3);
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn a_cancel_request_is_recorded_and_does_not_end_anything() {
    let (_dir, _path, mut journal) = open();
    let (job, attempt) = running(&mut journal, "k", 1);
    assert!(journal.request_cancel(job.job_id, 5_000).unwrap());
    assert!(!journal.request_cancel(job.job_id, 5_100).unwrap());
    assert_eq!(
        journal.cancel_requested_ms(job.job_id).unwrap(),
        Some(5_000)
    );
    assert_eq!(
        journal.attempt(attempt).unwrap().phase,
        AttemptPhase::LaunchConfirmed
    );
    let status = journal.status(job.job_id).unwrap();
    assert_eq!(
        (status.phase, status.cancel_requested_ms),
        (JobPhase::Running, Some(5_000))
    );
    let receipt = journal.close(attempt, 9_000, &cancelled()).unwrap();
    assert_eq!(receipt.timings.cancel_requested_ms, Some(5_000));
    assert!(matches!(
        journal.record_intent(job.job_id, id(300), &intent_local()),
        Err(Error::State(_))
    ));
    assert!(matches!(
        journal.request_cancel(id(9), 1),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn the_checker_reports_damage_it_is_not_vacuous() {
    let damage: [(&str, &str); 5] = [
        ("DELETE FROM receipts", "closed attempt without a receipt"),
        ("UPDATE attempts SET held = 1", "held flag disagrees with the latest receipt"),
        ("UPDATE receipts SET body = replace(body, '\"revision\":1', '\"revision\":1,\"x\":0')", "does not verify"),
        ("UPDATE receipts SET digest = 'sha256:' || printf('%064d', 0)", "digest column differs"),
        ("INSERT INTO receipts (attempt_id, revision, class, digest, created_ms, body) SELECT '00000000-0000-0000-0000-000000000000', 1, class, digest, created_ms, body FROM receipts", "receipt without its attempt"),
    ];
    for (sql, expected) in damage {
        let (_dir, path, mut journal) = open();
        let (_job, attempt) = running(&mut journal, "k", 1);
        journal.close(attempt, 9_000, &succeeded()).unwrap();
        assert!(journal.check().unwrap().is_empty());
        drop(journal);
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "foreign_keys", false).unwrap();
        raw.execute_batch(sql).unwrap();
        drop(raw);
        let journal = Journal::open(&path).unwrap();
        let problems = journal.check().unwrap();
        assert!(
            problems.iter().any(|p| p.contains(expected)),
            "{sql}: {problems:?}"
        );
    }
}

#[test]
fn the_database_itself_refuses_two_unsettled_attempts_and_orphans() {
    let (_dir, path, mut journal) = open();
    let job = job_with("k", 1);
    journal.submit(&job).unwrap();
    journal
        .record_intent(job.job_id, id(101), &intent_local())
        .unwrap();
    drop(journal);
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "foreign_keys", true).unwrap();
    let second = format!(
        "INSERT INTO attempts (attempt_id, job_id, number, phase, intent, intent_ms, schema_version) VALUES ('{}', '{}', 2, 'intent_written', '{{\"x\":1}}', 1, '1.0')",
        id(102),
        job.job_id
    );
    assert!(raw.execute_batch(&second).is_err());
    let orphan = format!(
        "INSERT INTO receipts (attempt_id, revision, class, digest, created_ms, body) VALUES ('{}', 1, 'unknown', 'x', 1, '{{}}')",
        id(555)
    );
    assert!(raw.execute_batch(&orphan).is_err());
    let no_intent = format!(
        "INSERT INTO attempts (attempt_id, job_id, number, phase, intent, intent_ms, schema_version) VALUES ('{}', '{}', 1, 'closed', '', 1, '1.0')",
        id(103),
        id(1)
    );
    assert!(raw.execute_batch(&no_intent).is_err());
}

#[test]
fn a_journal_from_a_newer_build_is_refused_and_an_old_one_reopens() {
    let (_dir, path, journal) = open();
    drop(journal);
    assert!(Journal::open(&path).is_ok());
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", 99).unwrap();
    drop(raw);
    assert!(matches!(Journal::open(&path), Err(Error::State(_))));
}
