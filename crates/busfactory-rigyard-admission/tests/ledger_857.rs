mod common;

use busfactory_rigyard_admission::model::{
    Constraint, Fairness, Limits, ProbeResult, Reason, Refusal, Status, Submission,
};
use busfactory_rigyard_admission::{Error, Ledger};
use busfactory_rigyard_journal::schema::{
    Arch, CommandSpec, DispatchIntent, EnvEntry, InputKind, InputRef, Job, Placement, Principal,
    PrincipalKind, Priority, ResourceRequest, SchemaVersion, Target, TargetKind, Toolchain, Trust,
};
use busfactory_rigyard_journal::Journal;
use common::*;

fn mars(rig: &mut Rig) {
    let mut p = probe("mars", 0);
    p.gpus = 1;
    p.devices = vec!["gpu0".into()];
    p.labels = vec!["arch:amd64".into(), "fast".into()];
    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(p), 0)
        .unwrap();
    rig.ledger
        .set_limits(
            "mars",
            &Limits {
                slots: 2,
                headroom_nano_cpus: CPU,
                headroom_memory_bytes: 4 * GIB,
                max_probe_age: 60,
            },
            0,
        )
        .unwrap();
}

fn refused(status: Status) -> Vec<Refusal> {
    match status {
        Status::Refused(list) => list,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn two_aliases_of_one_machine_share_one_entry_857() {
    let mut rig = rig();
    for alias in ["box", "box.tail1234.ts.net"] {
        rig.ledger
            .record_probe(alias, &ProbeResult::Reported(probe("m-1", 0)), 0)
            .unwrap();
    }
    rig.ledger.set_limits("box", &limits(2), 0).unwrap();
    let hosts = rig.ledger.hosts(0).unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].host_id, "m-1");
    assert_eq!(hosts[0].aliases, vec!["box", "box.tail1234.ts.net"]);

    for (n, alias) in [(1, "box"), (2, "box.tail1234.ts.net"), (3, "box")] {
        let mut s = small(n, "p");
        s.request.host = Some(alias.into());
        rig.ledger.submit(&s, 0).unwrap();
    }
    let admitted = rig.ledger.admit(0).unwrap();
    assert_eq!(nums(&order_of(&admitted)), vec![1, 2]);
    assert!(admitted.iter().all(|a| a.host_id == "m-1"));
    assert_eq!(
        rig.ledger.status(jid(3), 1, 0).unwrap(),
        Status::Queued(Reason::SlotsFull {
            in_use: 2,
            limit: 2
        })
    );
    assert_eq!(rig.ledger.hosts(0).unwrap()[0].slots_in_use, 2);
    assert!(rig.ledger.check().unwrap().is_empty());
}

#[test]
fn an_unrelated_alias_gets_its_own_entry_857() {
    let mut rig = rig();
    host_ready(&mut rig, "box", "m-1", 2);
    host_ready(&mut rig, "other", "m-2", 2);
    let ids: Vec<String> = rig
        .ledger
        .hosts(0)
        .unwrap()
        .into_iter()
        .map(|h| h.host_id)
        .collect();
    assert_eq!(ids, vec!["m-1", "m-2"]);
}

#[test]
fn an_alias_that_moves_to_another_machine_follows_it_857() {
    let mut rig = rig();
    host_ready(&mut rig, "box", "m-1", 2);
    rig.ledger
        .record_probe("box", &ProbeResult::Reported(probe("m-2", 1)), 1)
        .unwrap();
    rig.ledger.set_limits("box", &limits(2), 1).unwrap();
    let mut s = small(1, "p");
    s.request.host = Some("box".into());
    rig.ledger.submit(&s, 1).unwrap();
    let admitted = rig.ledger.admit(1).unwrap();
    assert_eq!(admitted[0].host_id, "m-2");
    assert_eq!(rig.ledger.hosts(1).unwrap().len(), 2);
    assert!(rig
        .ledger
        .events()
        .unwrap()
        .iter()
        .any(|e| e.kind == "ALIAS" && e.subject == "box"));
}

#[test]
fn never_probed_alias_waits_with_its_name_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    let mut s = small(1, "p");
    s.request.host = Some("ghost".into());
    let status = rig.ledger.submit(&s, 0).unwrap();
    assert_eq!(
        status,
        Status::Queued(Reason::NeverProbed {
            alias: "ghost".into()
        })
    );
    assert_eq!(
        match status {
            Status::Queued(r) => r.to_string(),
            _ => String::new(),
        },
        "no probe from ghost yet, so its capacity is unknown"
    );
    assert!(rig.ledger.admit(0).unwrap().is_empty());
}

#[test]
fn no_host_at_all_waits_857() {
    let mut rig = rig();
    assert_eq!(
        rig.ledger.submit(&small(1, "p"), 0).unwrap(),
        Status::Queued(Reason::NoHost)
    );
    assert!(rig.ledger.admit(0).unwrap().is_empty());
}

#[test]
fn a_stale_probe_blocks_new_reservations_and_a_fresh_one_resumes_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    assert_eq!(rig.ledger.admit(60).unwrap().len(), 1);

    rig.ledger.submit(&small(2, "p"), 61).unwrap();
    assert!(rig.ledger.admit(61).unwrap().is_empty());
    let status = rig.ledger.status(jid(2), 1, 61).unwrap();
    assert_eq!(
        status,
        Status::Queued(Reason::ProbeStale { age: 61, max: 60 })
    );
    match status {
        Status::Queued(r) => assert_eq!(
            r.to_string(),
            "the last probe is 61 ticks old and the limit is 60, so nothing new starts until a fresh one arrives"
        ),
        _ => unreachable!(),
    }
    assert_eq!(rig.ledger.active().unwrap().len(), 1);

    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(probe("mars", 62)), 62)
        .unwrap();
    assert_eq!(nums(&order_of(&rig.ledger.admit(62).unwrap())), vec![2]);
}

#[test]
fn a_probe_exactly_at_the_age_limit_is_still_fresh_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 60).unwrap();
    assert_eq!(rig.ledger.admit(60).unwrap().len(), 1);
}

#[test]
fn a_failed_probe_is_a_reason_and_a_success_clears_it_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 4);
    rig.ledger
        .record_probe(
            "mars",
            &ProbeResult::Failed {
                reason: "connection refused".into(),
            },
            5,
        )
        .unwrap();
    rig.ledger.submit(&small(1, "p"), 5).unwrap();
    assert!(rig.ledger.admit(5).unwrap().is_empty());
    let status = rig.ledger.status(jid(1), 1, 5).unwrap();
    assert_eq!(
        status,
        Status::Queued(Reason::ProbeFailed {
            tick: 5,
            error: "connection refused".into()
        })
    );
    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(probe("mars", 6)), 6)
        .unwrap();
    assert_eq!(rig.ledger.admit(6).unwrap().len(), 1);
}

#[test]
fn a_flapping_probe_admits_only_while_it_is_up_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 8);
    let mut admitted_at = Vec::new();
    for tick in 1..=8u64 {
        let result = if tick % 2 == 0 {
            ProbeResult::Failed {
                reason: "timeout".into(),
            }
        } else {
            ProbeResult::Reported(probe("mars", tick))
        };
        rig.ledger.record_probe("mars", &result, tick).unwrap();
        rig.ledger.submit(&small(tick as u128, "p"), tick).unwrap();
        for a in rig.ledger.admit(tick).unwrap() {
            admitted_at.push((tick, a.job_id));
        }
    }
    assert_eq!(admitted_at.len(), 7);
    assert!(admitted_at.iter().all(|(t, _)| t % 2 == 1));
    assert!(rig.ledger.check().unwrap().is_empty());
}

#[test]
fn a_failed_probe_of_an_unknown_alias_is_its_reason_857() {
    let mut rig = rig();
    rig.ledger
        .record_probe(
            "ghost",
            &ProbeResult::Failed {
                reason: "no route".into(),
            },
            3,
        )
        .unwrap();
    let mut s = small(1, "p");
    s.request.host = Some("ghost".into());
    assert_eq!(
        rig.ledger.submit(&s, 3).unwrap(),
        Status::Queued(Reason::ProbeFailed {
            tick: 3,
            error: "no route".into()
        })
    );
}

#[test]
fn an_older_probe_does_not_replace_a_newer_one_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(probe("mars", 50)), 50)
        .unwrap();
    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(probe("mars", 10)), 51)
        .unwrap();
    assert_eq!(rig.ledger.hosts(51).unwrap()[0].probe_age, Some(1));
    assert!(rig
        .ledger
        .events()
        .unwrap()
        .iter()
        .any(|e| e.kind == "PROBE_IGNORED"));
}

#[test]
fn lowering_two_slots_to_one_admits_nothing_new_and_touches_nothing_running_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    let running = rig.ledger.admit(0).unwrap();
    assert_eq!(running.len(), 2);

    rig.ledger.set_limits("mars", &limits(1), 1).unwrap();
    assert_eq!(rig.ledger.active().unwrap(), running);

    rig.ledger.submit(&small(3, "p"), 1).unwrap();
    assert!(rig.ledger.admit(1).unwrap().is_empty());
    assert_eq!(
        rig.ledger.status(jid(3), 1, 1).unwrap(),
        Status::Queued(Reason::SlotsOverLimit {
            in_use: 2,
            limit: 1
        })
    );
    assert_eq!(rig.ledger.active().unwrap(), running);

    rig.ledger.release(&running[0].reservation_id, 2).unwrap();
    assert!(rig.ledger.admit(2).unwrap().is_empty());
    assert_eq!(
        rig.ledger.status(jid(3), 1, 2).unwrap(),
        Status::Queued(Reason::SlotsFull {
            in_use: 1,
            limit: 1
        })
    );

    rig.ledger.release(&running[1].reservation_id, 3).unwrap();
    let next = rig.ledger.admit(3).unwrap();
    assert_eq!(nums(&order_of(&next)), vec![3]);
    assert_eq!(next[0].host_limit.limit_in_force, 1);
    assert_eq!(next[0].host_limit.running_before, 0);
    assert!(rig.ledger.check().unwrap().is_empty());
}

#[test]
fn lowering_the_memory_headroom_limit_stops_new_starts_and_keeps_the_running_job_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 4);
    rig.ledger.submit(&want(1, "p", CPU, 10 * GIB), 0).unwrap();
    let running = rig.ledger.admit(0).unwrap();
    assert_eq!(running.len(), 1);
    rig.ledger
        .set_limits(
            "mars",
            &Limits {
                slots: 4,
                headroom_nano_cpus: 0,
                headroom_memory_bytes: 8 * GIB,
                max_probe_age: 60,
            },
            1,
        )
        .unwrap();
    let view = &rig.ledger.hosts(1).unwrap()[0];
    assert_eq!(view.memory_free, 0);
    assert_eq!(view.limits.headroom_memory_bytes, 8 * GIB);
    rig.ledger.submit(&small(2, "p"), 1).unwrap();
    assert!(rig.ledger.admit(1).unwrap().is_empty());
    assert_eq!(queued_code(&rig, 2, 1), "memory_busy");
    assert_eq!(rig.ledger.active().unwrap(), running);
}

#[test]
fn a_slot_limit_of_zero_pauses_instead_of_refusing_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 0);
    let status = rig.ledger.submit(&small(1, "p"), 0).unwrap();
    assert_eq!(status, Status::Queued(Reason::Paused));
    rig.ledger.set_limits("mars", &limits(1), 1).unwrap();
    assert_eq!(rig.ledger.admit(1).unwrap().len(), 1);
}

#[test]
fn a_reduction_that_makes_a_queued_job_impossible_refuses_it_with_the_constraint_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    let mut needs_two = small(3, "p");
    needs_two.request.slots = 2;
    assert_eq!(
        rig.ledger.submit(&needs_two, 0).unwrap(),
        Status::Queued(Reason::SlotsFull {
            in_use: 2,
            limit: 2
        })
    );
    rig.ledger.set_limits("mars", &limits(1), 1).unwrap();
    assert!(rig.ledger.admit(1).unwrap().is_empty());
    assert_eq!(
        refused(rig.ledger.status(jid(3), 1, 1).unwrap()),
        vec![Refusal {
            host: "mars".into(),
            constraint: Constraint::Slots { need: 2, limit: 1 }
        }]
    );
}

#[test]
fn exceeds_memory_is_refused_at_once_with_the_numbers_857() {
    let mut rig = rig();
    mars(&mut rig);
    let list = refused(rig.ledger.submit(&want(1, "p", CPU, 13 * GIB), 0).unwrap());
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].constraint.code(), "exceeds_memory");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs 13 GiB, the host allows 12 GiB after headroom"
    );
    assert!(rig.ledger.admit(0).unwrap().is_empty());
}

#[test]
fn exceeds_cpu_is_refused_857() {
    let mut rig = rig();
    mars(&mut rig);
    let list = refused(rig.ledger.submit(&want(1, "p", 8 * CPU, GIB), 0).unwrap());
    assert_eq!(list[0].constraint.code(), "exceeds_cpu");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs 8 CPUs, the host allows 7 CPUs after headroom"
    );
}

#[test]
fn exceeds_slots_is_refused_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = small(1, "p");
    s.request.slots = 3;
    let list = refused(rig.ledger.submit(&s, 0).unwrap());
    assert_eq!(list[0].constraint.code(), "exceeds_slots");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs 3 slots and the limit is 2"
    );
}

#[test]
fn exceeds_gpus_is_refused_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = small(1, "p");
    s.request.gpus = 2;
    let list = refused(rig.ledger.submit(&s, 0).unwrap());
    assert_eq!(list[0].constraint.code(), "exceeds_gpus");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs 2 GPUs, the host has 1 GPU"
    );
}

#[test]
fn a_missing_device_is_refused_by_name_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = small(1, "p");
    s.request.devices = vec!["gpu1".into()];
    let list = refused(rig.ledger.submit(&s, 0).unwrap());
    assert_eq!(list[0].constraint.code(), "device_missing");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs device gpu1, which the host does not have"
    );
}

#[test]
fn a_missing_label_is_refused_by_name_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = small(1, "p");
    s.request.requires = vec!["bench".into()];
    let list = refused(rig.ledger.submit(&s, 0).unwrap());
    assert_eq!(list[0].constraint.code(), "label_missing");
    assert_eq!(
        list[0].to_string(),
        "host mars: needs the label bench, which the host does not carry"
    );
}

#[test]
fn every_failed_constraint_is_named_not_just_the_first_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = want(1, "p", CPU, 20 * GIB);
    s.request.requires = vec!["bench".into()];
    let codes: Vec<&str> = refused(rig.ledger.submit(&s, 0).unwrap())
        .iter()
        .map(|r| r.constraint.code())
        .collect();
    assert_eq!(codes, vec!["label_missing", "exceeds_memory"]);
}

#[test]
fn a_job_that_fits_when_the_host_is_empty_waits_instead_of_being_refused_857() {
    let mut rig = rig();
    mars(&mut rig);
    rig.ledger.submit(&want(1, "p", CPU, 8 * GIB), 0).unwrap();
    assert_eq!(rig.ledger.admit(0).unwrap().len(), 1);
    let status = rig.ledger.submit(&want(2, "p", CPU, 8 * GIB), 0).unwrap();
    assert_eq!(
        status,
        Status::Queued(Reason::MemoryBusy {
            need: 8 * GIB,
            free: 4 * GIB
        })
    );
}

#[test]
fn a_wait_for_memory_reads_the_way_a_person_would_say_it_857() {
    let mut rig = rig();
    mars(&mut rig);
    rig.ledger.submit(&want(1, "p", CPU, 10 * GIB), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    match rig.ledger.submit(&want(2, "p", CPU, 6 * GIB), 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "memory_busy");
            assert_eq!(
                reason.to_string(),
                "waiting for 6 GiB, 2 GiB free after headroom"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn slots_full_reads_as_a_count_857() {
    let mut rig = rig();
    mars(&mut rig);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    match rig.ledger.submit(&small(3, "p"), 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "slots_full");
            assert_eq!(reason.to_string(), "waiting for a slot, 2 of 2 in use");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn slots_over_limit_reads_as_a_count_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    rig.ledger.set_limits("mars", &limits(1), 0).unwrap();
    match rig.ledger.submit(&small(3, "p"), 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "slots_over_limit");
            assert_eq!(
                reason.to_string(),
                "the limit is 1 and 2 slots are in use, so nothing new starts until fewer than 1 run"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn cpu_busy_reads_as_a_count_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 8);
    rig.ledger.submit(&want(1, "p", 6 * CPU, GIB), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    match rig.ledger.submit(&want(2, "p", 4 * CPU, GIB), 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "cpu_busy");
            assert_eq!(
                reason.to_string(),
                "waiting for 4 CPUs, 2 CPUs free after headroom"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn gpus_busy_reads_as_a_count_857() {
    let mut rig = rig();
    let mut p = probe("mars", 0);
    p.gpus = 2;
    rig.ledger
        .record_probe("mars", &ProbeResult::Reported(p), 0)
        .unwrap();
    rig.ledger.set_limits("mars", &limits(4), 0).unwrap();
    let mut a = small(1, "p");
    a.request.gpus = 2;
    let mut b = small(2, "p");
    b.request.gpus = 1;
    rig.ledger.submit(&a, 0).unwrap();
    rig.ledger.admit(0).unwrap();
    match rig.ledger.submit(&b, 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "gpus_busy");
            assert_eq!(reason.to_string(), "waiting for 1 GPU, 0 GPUs free");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_exclusive_device_is_held_by_one_job_at_a_time_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut a = small(1, "p");
    a.request.devices = vec!["gpu0".into()];
    let mut b = small(2, "p");
    b.request.devices = vec!["gpu0".into()];
    rig.ledger.submit(&a, 0).unwrap();
    rig.ledger.submit(&b, 0).unwrap();
    let first = rig.ledger.admit(0).unwrap();
    assert_eq!(nums(&order_of(&first)), vec![1]);
    match rig.ledger.status(jid(2), 1, 0).unwrap() {
        Status::Queued(reason) => {
            assert_eq!(reason.code(), "device_busy");
            assert_eq!(
                reason.to_string(),
                format!(
                    "waiting for device gpu0, held by {}",
                    first[0].reservation_id
                )
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.ledger.hosts(0).unwrap()[0].devices_held.len(), 1);
    rig.ledger.release(&first[0].reservation_id, 1).unwrap();
    assert_eq!(nums(&order_of(&rig.ledger.admit(1).unwrap())), vec![2]);
    assert!(rig.ledger.check().unwrap().is_empty());
}

#[test]
fn with_no_host_named_a_job_is_refused_only_when_every_host_refuses_it_857() {
    let mut rig = rig();
    host_ready(&mut rig, "a", "m-a", 2);
    let mut big = probe("m-b", 0);
    big.memory_bytes = 64 * GIB;
    rig.ledger
        .record_probe("b", &ProbeResult::Reported(big), 0)
        .unwrap();
    rig.ledger.set_limits("b", &limits(2), 0).unwrap();

    rig.ledger.submit(&want(1, "p", CPU, 32 * GIB), 0).unwrap();
    let admitted = rig.ledger.admit(0).unwrap();
    assert_eq!(admitted[0].host_id, "m-b");

    let list = refused(rig.ledger.submit(&want(2, "p", CPU, 128 * GIB), 0).unwrap());
    let hosts: Vec<&str> = list.iter().map(|r| r.host.as_str()).collect();
    assert_eq!(hosts, vec!["m-a", "m-b"]);
}

#[test]
fn a_busy_host_beats_an_impossible_one_for_the_reason_857() {
    let mut rig = rig();
    host_ready(&mut rig, "a", "m-a", 1);
    let mut big = probe("m-b", 0);
    big.memory_bytes = 64 * GIB;
    rig.ledger
        .record_probe("b", &ProbeResult::Reported(big), 0)
        .unwrap();
    rig.ledger.set_limits("b", &limits(1), 0).unwrap();
    rig.ledger.submit(&want(1, "p", CPU, 32 * GIB), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    assert_eq!(
        rig.ledger.submit(&want(2, "p", CPU, 32 * GIB), 0).unwrap(),
        Status::Queued(Reason::SlotsFull {
            in_use: 1,
            limit: 1
        })
    );
}

#[test]
fn admission_fills_the_host_limit_counter_with_what_was_in_force_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 3);
    let generation = rig.ledger.generation();
    for n in 1..=3 {
        rig.ledger.submit(&small(n, "p"), 0).unwrap();
    }
    let admitted = rig.ledger.admit(0).unwrap();
    let counters: Vec<(u32, u32)> = admitted
        .iter()
        .map(|a| (a.host_limit.limit_in_force, a.host_limit.running_before))
        .collect();
    assert_eq!(counters, vec![(3, 0), (3, 1), (3, 2)]);
    assert!(admitted
        .iter()
        .all(|a| a.host_limit.scope == "mars" && a.host_limit.generation == generation));
}

#[test]
fn the_counter_goes_into_the_journal_attempt_intent_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    let job = journal_job(1);
    let mut journal = Journal::open(&rig.dir.path().join("journal.sqlite")).unwrap();
    journal.submit(&job).unwrap();
    rig.ledger
        .submit(&Submission::from_job(&job, 1), 0)
        .unwrap();
    let admitted = rig.ledger.admit(0).unwrap().remove(0);
    let intent = DispatchIntent {
        recorded_ms: 5,
        target: Target {
            kind: TargetKind::Local,
            name: "mars".into(),
            arch: Some(Arch::Amd64),
            id: None,
        },
        reservation_id: Some(admitted.reservation_id.clone()),
        host_limit: Some(admitted.host_limit.clone()),
    };
    let attempt = journal
        .record_intent(job.job_id, jid(900), &intent)
        .unwrap();
    assert_eq!(attempt.number, 1);
    let stored = journal.attempts(job.job_id).unwrap().remove(0);
    assert_eq!(stored.intent.host_limit, Some(admitted.host_limit));
    assert_eq!(stored.intent.reservation_id, Some(admitted.reservation_id));
}

fn journal_job(n: u128) -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: jid(n),
        idempotency_key: format!("key-{n}"),
        submitted_ms: 1,
        principal: Principal {
            name: "bob".into(),
            kind: PrincipalKind::Person,
            client: Some("agent-7".into()),
        },
        trust: Trust {
            project: "busfactory".into(),
            project_trust_digest: None,
            rig: None,
        },
        wave: None,
        lane: None,
        command: CommandSpec {
            argv: vec!["true".into()],
            cwd: ".".into(),
        },
        input: InputRef {
            kind: InputKind::Empty,
            digest: None,
            base_commit: None,
        },
        env: Vec::<EnvEntry>::new(),
        toolchain: Toolchain {
            name: "none".into(),
            channel: None,
            image_alias: None,
        },
        resources: ResourceRequest {
            nano_cpus: CPU,
            memory_bytes: GIB,
            disk_bytes: None,
            pids: None,
            gpus: 0,
        },
        placement: Placement {
            platform: None,
            requires: Vec::new(),
            pinned_target: None,
            allow_fallback: false,
        },
        limits: busfactory_rigyard_journal::schema::Limits {
            queue_timeout_seconds: None,
            execution_timeout_seconds: 600,
        },
        priority: Priority::Normal,
        imported_from: None,
    }
}

#[test]
fn a_job_becomes_a_submission_with_labels_devices_and_a_pinned_host_857() {
    let mut job = journal_job(7);
    job.resources.gpus = 1;
    job.priority = Priority::High;
    job.placement = Placement {
        platform: Some(Arch::Arm64),
        requires: vec!["device:gpu0".into(), "fast".into(), "fast".into()],
        pinned_target: Some("host-a".into()),
        allow_fallback: false,
    };
    let s = Submission::from_job(&job, 2);
    assert_eq!(s.job_id, jid(7));
    assert_eq!(s.attempt, 2);
    assert_eq!(s.who, who("busfactory", "bob", "agent-7"));
    assert_eq!(s.priority, Priority::High);
    assert_eq!(s.request.nano_cpus, CPU);
    assert_eq!(s.request.memory_bytes, GIB);
    assert_eq!(s.request.gpus, 1);
    assert_eq!(s.request.slots, 1);
    assert_eq!(s.request.devices, vec!["gpu0"]);
    assert_eq!(s.request.requires, vec!["arch:arm64", "fast"]);
    assert_eq!(s.request.host.as_deref(), Some("host-a"));
}

#[test]
fn submitting_twice_is_the_same_ticket_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 1);
    let first = rig.ledger.submit(&small(1, "p"), 0).unwrap();
    let again = rig.ledger.submit(&small(1, "p"), 3).unwrap();
    assert_eq!(first, again);
    assert_eq!(rig.ledger.admit(3).unwrap().len(), 1);
    assert_eq!(rig.ledger.admit(3).unwrap().len(), 0);
    let submits = rig
        .ledger
        .events()
        .unwrap()
        .iter()
        .filter(|e| e.kind == "SUBMIT")
        .count();
    assert_eq!(submits, 1);
}

#[test]
fn a_cancelled_ticket_never_starts_and_an_admitted_one_must_be_released_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 1);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    rig.ledger.cancel(jid(2), 1, 0).unwrap();
    let admitted = rig.ledger.admit(0).unwrap();
    assert_eq!(nums(&order_of(&admitted)), vec![1]);
    assert_eq!(rig.ledger.status(jid(2), 1, 0).unwrap(), Status::Cancelled);
    assert!(matches!(
        rig.ledger.cancel(jid(1), 1, 0),
        Err(Error::State(_))
    ));
}

#[test]
fn releasing_frees_everything_and_twice_is_harmless_857() {
    let mut rig = rig();
    mars(&mut rig);
    let mut s = want(1, "p", 2 * CPU, 4 * GIB);
    s.request.devices = vec!["gpu0".into()];
    s.request.gpus = 1;
    rig.ledger.submit(&s, 0).unwrap();
    let a = rig.ledger.admit(0).unwrap().remove(0);
    let busy = rig.ledger.hosts(0).unwrap().remove(0);
    assert_eq!(busy.slots_in_use, 1);
    assert_eq!(busy.gpus_free, 0);
    assert_eq!(busy.nano_cpus_free, 5 * CPU);
    assert_eq!(busy.memory_free, 8 * GIB);
    assert!(rig.ledger.release(&a.reservation_id, 1).unwrap());
    assert!(!rig.ledger.release(&a.reservation_id, 2).unwrap());
    let idle = rig.ledger.hosts(2).unwrap().remove(0);
    assert_eq!(idle.slots_in_use, 0);
    assert_eq!(idle.gpus_free, 1);
    assert_eq!(idle.nano_cpus_free, 7 * CPU);
    assert_eq!(idle.memory_free, 12 * GIB);
    assert!(idle.devices_held.is_empty());
    assert!(matches!(
        rig.ledger.release("nope/1", 3),
        Err(Error::NotFound(_))
    ));
    assert_eq!(rig.ledger.status(jid(1), 1, 2).unwrap(), Status::Released);
}

#[test]
fn the_host_view_shows_the_headroom_and_the_probe_age_857() {
    let mut rig = rig();
    mars(&mut rig);
    let view = rig.ledger.hosts(25).unwrap().remove(0);
    assert_eq!(view.limits.headroom_nano_cpus, CPU);
    assert_eq!(view.limits.headroom_memory_bytes, 4 * GIB);
    assert_eq!(view.probe_age, Some(25));
    assert_eq!(view.nano_cpus, 8 * CPU);
    assert_eq!(view.nano_cpus_free, 7 * CPU);
    assert_eq!(view.memory_free, 12 * GIB);
    assert_eq!(view.blocked, None);
    let stale = rig.ledger.hosts(100).unwrap().remove(0);
    assert_eq!(
        stale.blocked,
        Some(Reason::ProbeStale { age: 100, max: 60 })
    );
}

#[test]
fn a_handle_that_was_fenced_changes_nothing_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    let mut other = Ledger::open(&rig.dir.path().join("admission.sqlite")).unwrap();
    assert_eq!(other.generation(), rig.ledger.generation());
    let before = rig.ledger.events().unwrap().len();
    let claimed = other.claim_generation(1).unwrap();
    assert_eq!(claimed, rig.ledger.generation() + 1);
    assert_eq!(rig.ledger.current_generation().unwrap(), claimed);

    let after_claim = rig.ledger.events().unwrap().len();
    assert_eq!(after_claim, before + 1);
    for result in [
        rig.ledger.submit(&small(2, "p"), 2).map(|_| ()),
        rig.ledger.admit(2).map(|_| ()),
        rig.ledger.set_limits("mars", &limits(9), 2),
        rig.ledger.cancel(jid(1), 1, 2),
        rig.ledger.set_fairness(&Fairness::default()),
        rig.ledger
            .record_probe("mars", &ProbeResult::Reported(probe("mars", 2)), 2),
    ] {
        assert!(matches!(
            result,
            Err(Error::Fenced { adopted, current }) if adopted + 1 == current
        ));
    }
    assert_eq!(rig.ledger.events().unwrap().len(), after_claim);
    assert_eq!(other.admit(2).unwrap().len(), 1);
}

#[test]
fn check_sees_a_forged_reservation_that_no_one_could_have_been_granted_857() {
    let mut rig = rig();
    host_ready(&mut rig, "mars", "mars", 2);
    rig.ledger.submit(&small(1, "p"), 0).unwrap();
    rig.ledger.submit(&small(2, "p"), 0).unwrap();
    rig.ledger.admit(0).unwrap();
    assert!(rig.ledger.check().unwrap().is_empty());
    let raw = rusqlite::Connection::open(rig.dir.path().join("admission.sqlite")).unwrap();
    raw.execute("UPDATE reservations SET running_before = 0 WHERE job_id = ?1 AND attempt = 1 AND running_before = 1", [jid(2).to_string()])
        .unwrap();
    let problems = rig.ledger.check().unwrap();
    assert!(
        !problems.is_empty(),
        "a replay that disagrees must be reported"
    );
}

#[test]
fn fairness_settings_survive_a_reopen_857() {
    let mut rig = rig();
    let fairness = Fairness {
        aging_ticks: 7,
        small_nano_cpus: 2 * CPU,
        small_memory_bytes: 3 * GIB,
    };
    rig.ledger.set_fairness(&fairness).unwrap();
    drop(rig.ledger);
    let reopened = Ledger::open(&rig.dir.path().join("admission.sqlite")).unwrap();
    assert_eq!(reopened.fairness().unwrap(), fairness);
}
