mod common;

use busfactory_rigyard_journal::schema::{EndEvidence, Outcome, OutcomeClass, UnknownReason};
use busfactory_rigyard_offrig::lifecycle::{Event, ProbeAnswer, State};
use busfactory_rigyard_offrig::now_ms;
use busfactory_rigyard_offrig::store::{Error, Killed, Refusal, Store};
use common::{intent, job, uid, Lab};

const DEAD_PID: u32 = 2_000_000_000;

fn refused<T: std::fmt::Debug>(result: Result<T, Error>) -> Refusal {
    match result {
        Err(Error::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn lost_client() -> Outcome {
    Outcome::unknown(UnknownReason::ClientLost)
}

fn running(lab: &mut Lab, n: u128) -> (uuid::Uuid, uuid::Uuid) {
    let (job_id, attempt, ticket) = lab.dispatch(n);
    lab.store.claim(&ticket, DEAD_PID, now_ms()).unwrap();
    lab.store
        .record_spawn(attempt, DEAD_PID + 1, now_ms())
        .unwrap();
    lab.store
        .observe(attempt, Event::RunStart, now_ms())
        .unwrap();
    lab.store.observe(attempt, Event::Tick, now_ms()).unwrap();
    (job_id, attempt)
}

#[test]
fn begin_persists_the_intent_and_hands_out_a_ticket_for_the_current_generation() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(1);
    assert_eq!(ticket.attempt_id, attempt);
    assert_eq!(ticket.generation, lab.store.generation().unwrap());
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::IntentPersisted);
    assert!(lab.store.holds_reservation(attempt).unwrap());
}

#[test]
fn a_claim_launches_once_and_a_replay_of_the_same_ticket_is_refused() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(2);
    lab.store.claim(&ticket, DEAD_PID, now_ms()).unwrap();
    assert_eq!(lab.store.status(attempt).unwrap().state, State::Launched);
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::AlreadyStarted
    );
}

#[test]
fn refuses_a_start_with_an_old_generation() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(3);
    lab.store.fence().unwrap();
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::StaleGeneration
    );
    assert_eq!(
        lab.store.status(attempt).unwrap().state,
        State::IntentPersisted
    );
}

#[test]
fn refuses_a_start_with_a_forged_generation() {
    let mut lab = Lab::new();
    let (_, _, mut ticket) = lab.dispatch(4);
    ticket.generation += 41;
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::StaleGeneration
    );
}

#[test]
fn refuses_a_start_with_an_attempt_id_nobody_issued() {
    let mut lab = Lab::new();
    let (_, _, mut ticket) = lab.dispatch(5);
    ticket.attempt_id = uid(999_999);
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::UnknownAttempt
    );
}

#[test]
fn refuses_a_start_with_the_id_of_an_attempt_that_already_ended() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(6);
    lab.store
        .reject_before_launch(attempt, now_ms(), "test")
        .unwrap();
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::AttemptClosed
    );
}

#[test]
fn a_second_attempt_is_refused_while_the_first_is_open() {
    let mut lab = Lab::new();
    let (_, _, _) = lab.dispatch(7);
    assert_eq!(
        refused(lab.store.begin(uid(7), uid(7_777), &intent(7))),
        Refusal::OpenAttempt
    );
}

#[test]
fn a_second_attempt_is_refused_after_a_cancel_was_requested_for_the_job() {
    let mut lab = Lab::new();
    lab.store.journal.submit(&job(8)).unwrap();
    lab.store.journal.request_cancel(uid(8), now_ms()).unwrap();
    assert_eq!(
        refused(lab.store.begin(uid(8), uid(8_888), &intent(8))),
        Refusal::JobCancelled
    );
}

#[test]
fn an_unknown_attempt_keeps_its_reservation_quarantined_and_blocks_a_second_attempt() {
    let mut lab = Lab::new();
    let (job_id, attempt) = running(&mut lab, 9);
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    let status = lab.store.status(attempt).unwrap();
    assert_eq!((status.state, status.held), (State::Unknown, true));
    assert!(lab.store.holds_reservation(attempt).unwrap());
    let quarantined = lab.store.quarantined().unwrap();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(quarantined[0].attempt_id, attempt);
    assert_eq!(quarantined[0].reservation_id.as_deref(), Some("slot-9"));
    assert_eq!(
        refused(lab.store.begin(job_id, uid(9_999), &intent(9))),
        Refusal::PriorUnknown
    );
}

#[test]
fn present_or_unreachable_never_release_the_quarantine() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 10);
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    for answer in [ProbeAnswer::Present, ProbeAnswer::Unreachable] {
        assert_eq!(
            lab.store.reconcile(attempt, answer, now_ms()).unwrap(),
            State::Unknown
        );
        assert!(lab.store.status(attempt).unwrap().held);
        assert!(lab.store.holds_reservation(attempt).unwrap());
        assert_eq!(lab.store.quarantined().unwrap().len(), 1);
    }
}

#[test]
fn a_probe_that_proves_the_process_gone_releases_the_reservation_but_not_the_job() {
    let mut lab = Lab::new();
    let (job_id, attempt) = running(&mut lab, 11);
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    let state = lab
        .store
        .reconcile(attempt, ProbeAnswer::Gone, now_ms())
        .unwrap();
    assert_eq!(state, State::Finished);
    let status = lab.store.status(attempt).unwrap();
    assert!(!status.held);
    assert_eq!(status.last_class, Some(OutcomeClass::InfrastructureFailed));
    assert!(!lab.store.holds_reservation(attempt).unwrap());
    assert!(lab.store.quarantined().unwrap().is_empty());
    assert_eq!(
        refused(lab.store.begin(job_id, uid(11_111), &intent(11))),
        Refusal::PriorUnknown
    );
}

#[test]
fn a_gone_probe_after_a_requested_stop_resolves_as_cancelled_with_a_remote_acknowledgement() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 12);
    lab.store.kill(attempt, now_ms()).unwrap();
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    let state = lab
        .store
        .reconcile(attempt, ProbeAnswer::Gone, now_ms())
        .unwrap();
    assert_eq!(state, State::CancelConfirmed);
    let receipts = lab.store.journal.receipts(attempt).unwrap();
    let last = receipts.last().unwrap();
    assert_eq!(last.outcome.class, OutcomeClass::Cancelled);
    assert_eq!(last.outcome.end_evidence, EndEvidence::RemoteAck);
    assert_eq!(receipts.len(), 2);
}

#[test]
fn a_deadline_stop_resolves_as_timed_out() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 13);
    lab.store
        .observe(attempt, Event::Cancel { deadline: true }, now_ms())
        .unwrap();
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    lab.store
        .reconcile(attempt, ProbeAnswer::Gone, now_ms())
        .unwrap();
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::TimedOut)
    );
}

#[test]
fn reconcile_refuses_an_attempt_that_is_not_unknown() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 14);
    assert!(matches!(
        lab.store.reconcile(attempt, ProbeAnswer::Gone, now_ms()),
        Err(Error::Illegal(_))
    ));
}

#[test]
fn status_and_kill_by_id_answer_from_the_table_with_no_offrig_anywhere() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 15);
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Running);
    assert_eq!(status.wrapper_pid, Some(DEAD_PID));
    assert_eq!(status.client_pid, Some(DEAD_PID + 1));
    assert!(!status.wrapper_alive && !status.client_alive);
    assert!(status.heartbeat_ms.is_some());
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::NothingLocal
    );
    let after = lab.store.status(attempt).unwrap();
    assert_eq!(after.state, State::CancelRequested);
    assert!(after.cancel_requested_ms.is_some());
}

#[test]
fn kill_before_the_wrapper_claimed_the_attempt_ends_it_without_a_launch() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(16);
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::NothingLocal
    );
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Finished);
    assert_eq!(status.last_class, Some(OutcomeClass::Rejected));
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::AttemptClosed
    );
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::AlreadyEnded
    );
}

#[test]
fn a_stale_intent_nobody_claimed_is_closed_as_never_started_and_a_late_claim_loses() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(17);
    assert!(lab
        .store
        .reconcile_lost(now_ms(), 60_000)
        .unwrap()
        .is_empty());
    let closed = lab
        .store
        .reconcile_lost(now_ms() + 120_000, 60_000)
        .unwrap();
    assert_eq!(closed, vec![attempt]);
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::Rejected)
    );
    assert_eq!(
        refused(lab.store.claim(&ticket, DEAD_PID, now_ms())),
        Refusal::AttemptClosed
    );
}

#[test]
fn a_claimed_attempt_whose_wrapper_is_gone_becomes_unknown_and_held() {
    let mut lab = Lab::new();
    let (job_id, attempt, ticket) = lab.dispatch(18);
    lab.store.claim(&ticket, DEAD_PID, now_ms()).unwrap();
    let closed = lab.store.reconcile_lost(now_ms() + 1, 60_000).unwrap();
    assert_eq!(closed, vec![attempt]);
    let status = lab.store.status(attempt).unwrap();
    assert_eq!((status.state, status.held), (State::Unknown, true));
    assert_eq!(
        refused(lab.store.begin(job_id, uid(18_181), &intent(18))),
        Refusal::PriorUnknown
    );
}

#[test]
fn a_running_attempt_with_a_stale_heartbeat_and_no_wrapper_becomes_unknown() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 19);
    let closed = lab.store.reconcile_lost(now_ms() + 5_000, 1_000).unwrap();
    assert_eq!(closed, vec![attempt]);
    assert_eq!(lab.store.status(attempt).unwrap().state, State::Unknown);
    let again = lab.store.reconcile_lost(now_ms() + 9_000, 1_000).unwrap();
    assert!(again.is_empty());
}

#[test]
fn the_handle_table_and_the_journal_survive_a_reopen_and_still_quarantine() {
    let mut lab = Lab::new();
    let (job_id, attempt) = running(&mut lab, 20);
    lab.store.settle(attempt, now_ms(), lost_client()).unwrap();
    lab.reopen();
    let status = lab.store.status(attempt).unwrap();
    assert_eq!((status.state, status.held), (State::Unknown, true));
    assert_eq!(lab.store.quarantined().unwrap().len(), 1);
    assert_eq!(
        refused(lab.store.begin(job_id, uid(20_202), &intent(20))),
        Refusal::PriorUnknown
    );
}

#[test]
fn a_stale_wrapper_that_settles_after_the_attempt_was_closed_is_refused() {
    let mut lab = Lab::new();
    let (_, attempt) = running(&mut lab, 21);
    lab.store.reconcile_lost(now_ms() + 5_000, 1_000).unwrap();
    assert!(matches!(
        lab.store.settle(attempt, now_ms(), lost_client()),
        Err(Error::Illegal(_))
    ));
}

#[test]
fn opening_twice_on_one_directory_shares_the_same_rows() {
    let mut lab = Lab::new();
    let (_, attempt, _) = lab.dispatch(22);
    let other = Store::open(&lab.store_dir()).unwrap();
    assert_eq!(other.status(attempt).unwrap().state, State::IntentPersisted);
}
