mod common;

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_admission::{Error, Ledger};
use common::*;

fn two_slots() -> Rig {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig
}

#[test]
fn a_closed_ledger_admits_nobody_and_keeps_the_queue_as_it_was_860() {
    let mut rig = two_slots();
    rig.ledger.submit(&small(1, "A"), 0).unwrap();
    rig.ledger.submit(&small(2, "A"), 0).unwrap();
    assert!(!rig.ledger.is_closed().unwrap());
    rig.ledger.set_closed(true, 1).unwrap();
    assert!(rig.ledger.is_closed().unwrap());
    assert!(rig.ledger.admit(2).unwrap().is_empty());
    assert!(rig.ledger.active().unwrap().is_empty());
    for n in [1, 2] {
        assert!(!matches!(
            rig.ledger.status(jid(n), 1, 2).unwrap(),
            Status::Admitted(_)
        ));
    }
}

#[test]
fn reopening_lets_the_queue_through_in_the_order_it_came_860() {
    let mut rig = two_slots();
    rig.ledger.submit(&small(1, "A"), 0).unwrap();
    rig.ledger.submit(&small(2, "A"), 0).unwrap();
    rig.ledger.set_closed(true, 1).unwrap();
    rig.ledger.set_closed(false, 2).unwrap();
    let admitted: Vec<_> = rig
        .ledger
        .admit(3)
        .unwrap()
        .into_iter()
        .map(|a| a.job_id)
        .collect();
    assert_eq!(admitted, vec![jid(1), jid(2)]);
}

#[test]
fn closing_survives_a_new_handle_and_is_in_the_event_log_860() {
    let mut rig = two_slots();
    rig.ledger.set_closed(true, 1).unwrap();
    let again = Ledger::open(&rig.dir.path().join("admission.sqlite")).unwrap();
    assert!(again.is_closed().unwrap());
    rig.ledger.set_closed(false, 2).unwrap();
    let kinds: Vec<String> = rig
        .ledger
        .events()
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .filter(|k| k == "CLOSE" || k == "OPEN")
        .collect();
    assert_eq!(kinds, vec!["CLOSE", "OPEN"]);
}

#[test]
fn a_handle_from_an_older_generation_cannot_close_or_open_the_ledger_860() {
    let mut rig = two_slots();
    let mut stale = Ledger::open(&rig.dir.path().join("admission.sqlite")).unwrap();
    let claimed = rig.ledger.claim_generation(1).unwrap();
    for closed in [true, false] {
        match stale.set_closed(closed, 2) {
            Err(Error::Fenced { adopted, current }) => {
                assert_eq!((adopted + 1, current), (claimed, claimed));
            }
            other => panic!("wanted a fence, got {other:?}"),
        }
    }
    assert!(!rig.ledger.is_closed().unwrap());
}
