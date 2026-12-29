mod common;

use busfactory_rigyard_admission::model::{Fairness, Reason, Status, Submission};
use busfactory_rigyard_journal::schema::Priority;
use common::*;

fn one_slot() -> Rig {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 1);
    rig
}

fn by(n: u128, project: &str, principal: &str, agent: &str) -> Submission {
    let mut s = small(n, project);
    s.who = who(project, principal, agent);
    s
}

#[test]
fn projects_take_turns_whatever_the_submission_order_857() {
    let mut rig = one_slot();
    for n in 1..=6 {
        rig.ledger.submit(&small(n, "A"), 0).unwrap();
    }
    for n in 7..=8 {
        rig.ledger.submit(&small(n, "B"), 0).unwrap();
    }
    let order = nums(&serve_one_at_a_time(&mut rig, 0));
    assert_eq!(order, vec![1, 7, 2, 8, 3, 4, 5, 6]);
}

#[test]
fn principals_inside_a_project_take_turns_857() {
    let mut rig = one_slot();
    for n in 1..=4 {
        rig.ledger.submit(&by(n, "P", "u1", ""), 0).unwrap();
    }
    rig.ledger.submit(&by(5, "P", "u2", ""), 0).unwrap();
    let order = nums(&serve_one_at_a_time(&mut rig, 0));
    assert_eq!(order, vec![1, 5, 2, 3, 4]);
}

#[test]
fn agents_of_one_principal_take_turns_857() {
    let mut rig = one_slot();
    for n in 1..=3 {
        rig.ledger.submit(&by(n, "P", "u", "agent-1"), 0).unwrap();
    }
    rig.ledger.submit(&by(4, "P", "u", "agent-2"), 0).unwrap();
    let order = nums(&serve_one_at_a_time(&mut rig, 0));
    assert_eq!(order, vec![1, 4, 2, 3]);
}

#[test]
fn a_project_is_charged_for_the_size_of_what_it_ran_857() {
    let mut rig = one_slot();
    rig.ledger.submit(&want(1, "A", CPU, 6 * GIB), 0).unwrap();
    rig.ledger.submit(&want(2, "A", CPU, 3 * GIB), 0).unwrap();
    for n in 3..=5 {
        rig.ledger.submit(&want(n, "B", CPU, 3 * GIB), 0).unwrap();
    }
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 0)), vec![1, 3, 4, 2, 5]);
}

#[test]
fn priority_goes_before_the_size_class_and_the_turn_857() {
    let mut rig = one_slot();
    let mut low = small(1, "A");
    low.priority = Priority::Low;
    let normal = small(2, "A");
    let mut high = small(3, "A");
    high.priority = Priority::High;
    for s in [&low, &normal, &high] {
        rig.ledger.submit(s, 0).unwrap();
    }
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 0)), vec![3, 2, 1]);
}

#[test]
fn a_short_check_goes_before_a_large_job_that_has_not_aged_857() {
    let mut rig = one_slot();
    rig.ledger
        .submit(&want(1, "A", 4 * CPU, 8 * GIB), 0)
        .unwrap();
    rig.ledger.submit(&small(2, "A"), 0).unwrap();
    rig.ledger.submit(&small(3, "B"), 0).unwrap();
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 5)), vec![2, 3, 1]);
}

#[test]
fn an_aged_large_job_goes_first_whatever_its_priority_857() {
    let mut rig = one_slot();
    rig.ledger
        .set_fairness(&Fairness {
            aging_ticks: 10,
            ..Fairness::default()
        })
        .unwrap();
    let mut large = want(1, "A", 4 * CPU, 8 * GIB);
    large.priority = Priority::Low;
    rig.ledger.submit(&large, 0).unwrap();
    let mut urgent_small = small(2, "A");
    urgent_small.priority = Priority::High;
    rig.ledger.submit(&urgent_small, 5).unwrap();
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 10)), vec![1, 2]);
}

#[test]
fn a_key_that_comes_back_does_not_bank_credit_857() {
    let mut rig = one_slot();
    for n in 1..=3 {
        rig.ledger.submit(&small(n, "A"), 0).unwrap();
    }
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 0)), vec![1, 2, 3]);
    rig.ledger.submit(&small(4, "A"), 1).unwrap();
    rig.ledger.submit(&small(5, "B"), 1).unwrap();
    rig.ledger.submit(&small(6, "A"), 1).unwrap();
    rig.ledger.submit(&small(7, "B"), 1).unwrap();
    assert_eq!(nums(&serve_one_at_a_time(&mut rig, 1)), vec![4, 5, 6, 7]);
}

#[test]
fn a_larger_job_that_does_not_fit_does_not_stop_a_smaller_one_behind_it_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 4);
    rig.ledger.submit(&want(1, "A", CPU, 12 * GIB), 0).unwrap();
    rig.ledger.submit(&want(2, "A", CPU, 12 * GIB), 0).unwrap();
    rig.ledger.submit(&small(3, "A"), 0).unwrap();
    let admitted = rig.ledger.admit(0).unwrap();
    assert_eq!(nums(&order_of(&admitted)), vec![3, 1]);
    assert_eq!(queued_code(&rig, 2, 0), "memory_busy");
}

#[test]
fn an_aged_job_that_waits_for_capacity_closes_the_host_to_the_rest_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 4);
    rig.ledger
        .set_fairness(&Fairness {
            aging_ticks: 10,
            ..Fairness::default()
        })
        .unwrap();
    for n in 1..=3 {
        rig.ledger.submit(&small(n, "A"), 0).unwrap();
    }
    assert_eq!(rig.ledger.admit(0).unwrap().len(), 3);
    rig.ledger.submit(&want(10, "A", CPU, 14 * GIB), 0).unwrap();
    rig.ledger.submit(&small(11, "B"), 5).unwrap();

    assert_eq!(nums(&order_of(&rig.ledger.admit(5).unwrap())), vec![11]);

    rig.ledger.submit(&small(12, "B"), 9).unwrap();
    assert!(rig.ledger.admit(10).unwrap().is_empty());
    assert_eq!(
        rig.ledger.status(jid(12), 1, 10).unwrap(),
        Status::Queued(Reason::HeldForAged {
            job: jid(10),
            age: 10
        })
    );
    let held = rig.ledger.status(jid(12), 1, 10).unwrap();
    match held {
        Status::Queued(r) => assert_eq!(
            r.to_string(),
            format!(
                "holding for job {}, which has waited 10 ticks and takes the next free capacity",
                jid(10)
            )
        ),
        _ => unreachable!(),
    }
    for a in rig.ledger.active().unwrap() {
        rig.ledger.release(&a.reservation_id, 11).unwrap();
    }
    let next = rig.ledger.admit(11).unwrap();
    assert_eq!(nums(&order_of(&next)), vec![10, 12]);
}

#[test]
fn the_status_of_a_job_that_will_start_next_round_is_ready_857() {
    let mut rig = one_slot();
    assert_eq!(rig.ledger.submit(&small(1, "A"), 0).unwrap(), Status::Ready);
}
