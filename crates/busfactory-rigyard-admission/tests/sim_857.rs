mod common;

use busfactory_rigyard_admission::model::{Fairness, Who};
use busfactory_rigyard_journal::schema::Priority;
use common::sim::*;
use common::*;

const RY01_TRACE_DIGEST: &str = "740c0891733499d22913fd9f33201336baad683346492e37e732887f51a96ff4";

fn phase(slots: u32, lower: Option<(usize, u32)>) -> Spec {
    let mut spec = Spec::new(trace_20(), slots);
    spec.lower = lower;
    spec
}

fn assert_clean(spec: &Spec, out: &Outcome, limit: u32) {
    assert_eq!(out.started.len(), 60, "every job is admitted exactly once");
    assert_eq!(out.ended.len(), 60);
    assert_eq!(out.refused, 0);
    assert_eq!(out.starts_over_limit, 0);
    assert_eq!(out.resource_violations, 0);
    assert!(out.max_running <= limit);
    assert_eq!(out.in_use_at_rest, 0);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert!(
        bound_violations(spec, out).is_empty(),
        "{:?}",
        bound_violations(spec, out)
    );
}

#[test]
fn the_workload_is_the_ry01_trace_of_20_clients_857() {
    let jobs = trace_20();
    assert_eq!(jobs.len(), 60);
    assert_eq!(trace_digest(&jobs), RY01_TRACE_DIGEST);
    let a = jobs.iter().filter(|j| j.who.project == "A").count();
    let b = jobs.iter().filter(|j| j.who.project == "B").count();
    assert_eq!((a, b), (30, 30));
}

#[test]
fn twenty_clients_on_two_slots_never_exceed_two_857() {
    let spec = phase(2, None);
    let out = run(&spec);
    print("two_slots", &out);
    println!(
        "two_slots longest wait by project: {}",
        waits_by_project(&spec, &out)
    );
    assert_clean(&spec, &out, 2);
    assert_eq!(out.max_running, 2);
    let again = run(&spec);
    assert_eq!(out.log, again.log, "same inputs, same trace");
}

#[test]
fn twenty_clients_on_one_slot_never_exceed_one_857() {
    let spec = phase(1, None);
    let out = run(&spec);
    print("one_slot", &out);
    println!(
        "one_slot longest wait by project: {}",
        waits_by_project(&spec, &out)
    );
    assert_clean(&spec, &out, 1);
    assert_eq!(out.max_running, 1);
    let again = run(&spec);
    assert_eq!(out.log, again.log);
}

#[test]
fn lowering_from_two_slots_to_one_midway_starts_nothing_over_the_new_limit_857() {
    let spec = phase(2, Some((6, 1)));
    let out = run(&spec);
    print("reduce", &out);
    println!(
        "reduce longest wait by project: {}",
        waits_by_project(&spec, &out)
    );
    assert_clean(&spec, &out, 2);
    let lowered_at = out
        .log
        .iter()
        .position(|l| l.contains(" limit 1 "))
        .expect("the limit was lowered");
    let admits_after: Vec<&String> = out.log[lowered_at..]
        .iter()
        .filter(|l| l.contains(" admit "))
        .collect();
    assert!(!admits_after.is_empty());
    assert!(admits_after.iter().all(|l| l.contains("running=1 limit=1")));
    let again = run(&spec);
    assert_eq!(out.log, again.log);
}

fn stream_with_one_large(aging: u64) -> Spec {
    let mut jobs = Vec::new();
    let mut id = 1u128;
    for tick in 0..200u64 {
        jobs.push(SimJob {
            id,
            name: format!("s{tick:03}"),
            who: who("p", "stream", ""),
            priority: Priority::Normal,
            ticks: 4,
            cpu: CPU,
            mem: GIB,
            start: Start::At(tick),
        });
        id += 1;
    }
    jobs.push(SimJob {
        id: 1000,
        name: "large".into(),
        who: who("p", "big", ""),
        priority: Priority::Normal,
        ticks: 10,
        cpu: 2 * CPU,
        mem: 6 * GIB,
        start: Start::At(10),
    });
    let mut spec = Spec::new(jobs, 4);
    spec.host_mem = 8 * GIB;
    spec.fairness = Fairness {
        aging_ticks: aging,
        ..Fairness::default()
    };
    spec
}

#[test]
fn a_large_job_among_a_stream_of_small_ones_starts_within_the_stated_bound_857() {
    let spec = stream_with_one_large(20);
    let out = run(&spec);
    print("large_among_small", &out);
    let (waited, bound) = bound_for(&spec, &out, 1000);
    println!(
        "large job waited {waited} ticks, stated bound {bound}, aging {}",
        spec.fairness.aging_ticks
    );
    assert!(waited <= bound);
    assert_eq!(out.resource_violations, 0);
    assert!(out.problems.is_empty());
    let waited = out.started[&1000] - out.submitted[&1000];
    assert!(
        waited >= 20,
        "it was behind the small ones until it aged: {waited}"
    );
    assert!(
        bound_violations(&spec, &out).is_empty(),
        "{:?}",
        bound_violations(&spec, &out)
    );
    assert!(
        out.started[&1000] < 200,
        "it started while the stream still ran"
    );
}

#[test]
fn with_aging_switched_off_the_large_job_waits_for_the_stream_to_end_857() {
    let spec = stream_with_one_large(u64::MAX);
    let out = run(&spec);
    println!(
        "negative control, aging off: the large job started at tick {}, the stream ended at tick 199",
        out.started[&1000]
    );
    assert!(
        out.started[&1000] >= 200,
        "negative control: without aging it started at {}",
        out.started[&1000]
    );
}

#[test]
fn two_projects_with_equal_demand_get_equal_turns_857() {
    let mut jobs = Vec::new();
    for n in 0..30u128 {
        jobs.push(SimJob {
            id: n + 1,
            name: format!("a{n:02}"),
            who: Who {
                project: "A".into(),
                principal: format!("a{}", n % 5),
                agent: String::new(),
            },
            priority: Priority::Normal,
            ticks: 3,
            cpu: CPU,
            mem: GIB,
            start: Start::At(0),
        });
    }
    for n in 0..6u128 {
        jobs.push(SimJob {
            id: 100 + n,
            name: format!("b{n:02}"),
            who: who("B", "solo", ""),
            priority: Priority::Normal,
            ticks: 3,
            cpu: CPU,
            mem: GIB,
            start: Start::At(0),
        });
    }
    let out = run(&Spec::new(jobs, 1));
    let ranks: Vec<usize> = out
        .start_order
        .iter()
        .enumerate()
        .filter(|(_, id)| **id >= 100)
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(ranks.len(), 6);
    assert!(
        *ranks.last().unwrap() <= 12,
        "B's six jobs ran in the first 12 turns: {ranks:?}"
    );
    assert!(out.problems.is_empty());
}
