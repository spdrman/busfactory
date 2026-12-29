mod lab863;

use busfactory_rigyard_admission::model::{Reason, Status};
use busfactory_rigyard_journal::schema::{OutcomeClass, UnknownReason};
use busfactory_rigyard_offrig::lifecycle::{probe_answer, ProbeAnswer, State};
use lab863::*;

#[test]
fn an_unknown_attempt_keeps_its_reservation_until_a_probe_finds_the_command_gone_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(110, "rig-a", &["lose", "TOKEN-Q1", "900"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1110);
    assert_eq!(lab.run(&admitted, attempt), 12);
    assert_eq!(
        lab.receipts(attempt)[0].outcome.unknown_reason,
        Some(UnknownReason::ClientLost)
    );

    assert!(!lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
    assert_eq!(
        lab.ledger.active().unwrap(),
        std::slice::from_ref(&admitted)
    );
    assert_eq!(lab.adapter.store.quarantined().unwrap().len(), 1);

    let present = probe_answer(&lab.listing(attempt), attempt);
    assert_eq!(present, ProbeAnswer::Present);
    let state = lab
        .adapter
        .store
        .reconcile(attempt, present, busfactory_rigyard_offrig::now_ms())
        .unwrap();
    assert_eq!(state, State::Unknown);
    assert!(!lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 3)
        .unwrap());

    assert!(wait_until(30, || lab.effects_of(attempt) == 1));
    assert!(wait_until(30, || probe_answer(
        &lab.listing(attempt),
        attempt
    ) == ProbeAnswer::Gone));
    let state = lab
        .adapter
        .store
        .reconcile(
            attempt,
            ProbeAnswer::Gone,
            busfactory_rigyard_offrig::now_ms(),
        )
        .unwrap();
    assert_eq!(state, State::Finished);
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 4)
        .unwrap());
    assert!(lab.ledger.active().unwrap().is_empty());
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(lab.effects_of(attempt), 1);
}

#[test]
fn an_unreachable_probe_keeps_the_attempt_unknown_and_the_reservation_held_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(111, "rig-a", &["lose", "TOKEN-Q2", "200"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1111);
    lab.run(&admitted, attempt);
    let state = lab
        .adapter
        .store
        .reconcile(
            attempt,
            ProbeAnswer::Unreachable,
            busfactory_rigyard_offrig::now_ms(),
        )
        .unwrap();
    assert_eq!(state, State::Unknown);
    assert!(!lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
}

#[test]
fn a_second_job_waits_for_the_slot_a_quarantined_attempt_holds_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 1);
    let first = lab.job(112, "rig-a", &["lose", "TOKEN-Q3", "600"]);
    let admitted = lab.admit(&first);
    let attempt = uid(1112);
    lab.run(&admitted, attempt);

    let second = lab.job(113, "rig-a", &["ok", "TOKEN-Q3B"]);
    match lab.queue(&second, 1) {
        Status::Queued(Reason::SlotsFull {
            in_use: 1,
            limit: 1,
        }) => {}
        other => panic!("{other:?}"),
    }
    lab.ledger.admit(5).unwrap();
    assert!(matches!(
        lab.ledger.status(second.job_id, 1, 5).unwrap(),
        Status::Queued(_)
    ));
    assert!(wait_until(30, || probe_answer(
        &lab.listing(attempt),
        attempt
    ) == ProbeAnswer::Gone));
    lab.adapter
        .store
        .reconcile(
            attempt,
            ProbeAnswer::Gone,
            busfactory_rigyard_offrig::now_ms(),
        )
        .unwrap();
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 6)
        .unwrap());
    lab.ledger.admit(6).unwrap();
    assert!(matches!(
        lab.ledger.status(second.job_id, 1, 6).unwrap(),
        Status::Admitted(_)
    ));
}

#[test]
fn a_device_lock_stays_with_a_quarantined_attempt_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let mut job = lab.job(114, "rig-a", &["lose", "TOKEN-Q4", "500"]);
    job.placement.requires = vec!["device:dev0".into()];
    let admitted = lab.admit(&job);
    let attempt = uid(1114);
    lab.run(&admitted, attempt);
    let held = |lab: &Lab| lab.ledger.hosts(2).unwrap()[0].devices_held.clone();
    assert_eq!(held(&lab).len(), 1);

    let rival = {
        let mut rival = lab.job(115, "rig-a", &["ok", "TOKEN-Q4B"]);
        rival.placement.requires = vec!["device:dev0".into()];
        rival
    };
    match lab.queue(&rival, 1) {
        Status::Queued(Reason::DeviceBusy { .. }) => {}
        other => panic!("{other:?}"),
    }
    assert!(wait_until(30, || probe_answer(
        &lab.listing(attempt),
        attempt
    ) == ProbeAnswer::Gone));
    lab.adapter
        .store
        .reconcile(
            attempt,
            ProbeAnswer::Gone,
            busfactory_rigyard_offrig::now_ms(),
        )
        .unwrap();
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 3)
        .unwrap());
    assert!(held(&lab).is_empty());
}

#[test]
fn an_open_attempt_is_never_released_and_a_cancel_ends_it_cancelled_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(116, "rig-a", &["hang", "TOKEN-Q5"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1116);
    let dispatched = lab.dispatch(&admitted, attempt).unwrap();
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .unwrap()
        .state
        == State::Running));
    assert!(!lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
    assert_eq!(lab.ledger.active().unwrap().len(), 1);

    lab.adapter
        .store
        .kill(attempt, busfactory_rigyard_offrig::now_ms())
        .unwrap();
    wait(dispatched.child.unwrap());
    assert_eq!(
        lab.receipts(attempt)[0].outcome.class,
        OutcomeClass::Cancelled
    );
    assert_eq!(lab.effects_of(attempt), 0);
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 3)
        .unwrap());
}
