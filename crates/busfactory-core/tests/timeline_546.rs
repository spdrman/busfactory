use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::durable::{trace, Input, Record, Run};
use busfactory_core::route::sched::Outcome;
use busfactory_core::route::timeline::{build, Kind, Segment, Timeline};
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use serde_json::Value;

const CHAIN: &str = r#"
name = "read-chain"
description = "two reads"

[[stop]]
id = "a"
driver = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"

[[stop]]
id = "b"
driver = "explore"
requires = ["repo_read"]
prompt = "Look again: {{stops.a.summary}}"
on_fail = "retry:1"

[approvals]
required_for = ["repo_read"]
"#;

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("t", CHAIN).unwrap();
    compile(&wf, CHAIN, &drivers, &Redactor::new()).unwrap()
}

fn drive(journey: &mut Run, input: Input) {
    journey.apply(input).unwrap();
}

fn recorded() -> (Value, Vec<Record>) {
    let plan = plan();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    for k in ["a", "b"] {
        drive(
            &mut journey,
            Input::SetAccount {
                stop: k.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            },
        );
    }
    let approve = |journey: &mut Run, k: &str| {
        drive(
            journey,
            Input::Approve {
                stop: k.into(),
                by: "rom".into(),
            },
        )
    };
    let report = |journey: &mut Run, k: &str, ok: bool| {
        let outcome = if ok {
            Outcome::Completed {
                artifact_valid: true,
            }
        } else {
            Outcome::Failed {
                retryable: true,
                reason: "timeout".into(),
            }
        };
        drive(
            journey,
            Input::Report {
                stop: k.into(),
                outcome,
            },
        )
    };
    drive(&mut journey, Input::Advance);
    approve(&mut journey, "a");
    drive(&mut journey, Input::Advance);
    report(&mut journey, "a", true);
    drive(&mut journey, Input::Advance);
    approve(&mut journey, "b");
    drive(&mut journey, Input::Advance);
    report(&mut journey, "b", false);
    drive(&mut journey, Input::Advance);
    approve(&mut journey, "a");
    drive(&mut journey, Input::Advance);
    report(&mut journey, "a", true);
    drive(&mut journey, Input::Advance);
    approve(&mut journey, "b");
    drive(&mut journey, Input::Advance);
    report(&mut journey, "b", true);
    let mut records = trace(root.path(), journey.journey_id(), journey.attempt_id()).unwrap();
    let at = [
        0, 0, 0, 0, 2000, 2000, 5000, 5000, 6000, 6500, 9000, 9000, 9500, 9500, 12000, 12000,
        12500, 12500, 15000,
    ];
    assert_eq!(records.len(), at.len());
    for (r, ms) in records.iter_mut().zip(at) {
        r.at_unix_ms = 1_000_000 + ms;
    }
    (plan, records)
}

fn seg(kind: Kind, attempt: u32, start_ms: u64, end_ms: u64, open: bool, failed: bool) -> Segment {
    Segment {
        kind,
        attempt,
        start_ms,
        end_ms,
        open,
        failed,
    }
}

fn row<'a>(t: &'a Timeline, stop: &str) -> &'a [Segment] {
    &t.rows.iter().find(|r| r.stop == stop).unwrap().segments
}

#[test]
fn a_finished_journey_has_its_gate_queue_run_and_retry_segments_on_one_clock() {
    let (plan, records) = recorded();
    let t = build(&plan, &records, None).unwrap();
    assert_eq!(
        t.rows.iter().map(|r| r.stop.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(
        row(&t, "a"),
        [
            seg(Kind::Gate, 1, 0, 2000, false, false),
            seg(Kind::Run, 1, 2000, 5000, false, false),
            seg(Kind::Gate, 2, 9000, 9500, false, false),
            seg(Kind::Run, 2, 9500, 12000, false, false),
        ]
    );
    assert_eq!(
        row(&t, "b"),
        [
            seg(Kind::Gate, 1, 5000, 6000, false, false),
            seg(Kind::Queue, 1, 6000, 6500, false, false),
            seg(Kind::Run, 1, 6500, 9000, false, true),
            seg(Kind::Gate, 2, 12000, 12500, false, false),
            seg(Kind::Run, 2, 12500, 15000, false, false),
        ]
    );
}

#[test]
fn the_totals_give_wall_time_summed_stop_time_and_the_parallelism_reached() {
    let (plan, records) = recorded();
    let t = build(&plan, &records, None).unwrap();
    assert_eq!(t.totals.wall_ms, 15000);
    assert_eq!(t.totals.stop_ms, 10500);
    assert_eq!((t.totals.parallel, t.totals.widest), (1, 1));
    assert!(t.rows.iter().all(|r| r.critical));
}

#[test]
fn a_running_journey_ends_its_open_segment_at_now() {
    let (plan, records) = recorded();
    let t = build(&plan, &records[..14], Some(1_000_000 + 11000)).unwrap();
    assert_eq!(
        row(&t, "a").last().unwrap(),
        &seg(Kind::Run, 2, 9500, 11000, true, false)
    );
    assert_eq!(row(&t, "b").len(), 3);
    assert_eq!(t.totals.wall_ms, 11000);
}

#[test]
fn a_stop_held_for_a_person_is_an_open_gate_segment() {
    let (plan, records) = recorded();
    let t = build(&plan, &records[..4], Some(1_000_000 + 3000)).unwrap();
    assert_eq!(row(&t, "a"), [seg(Kind::Gate, 1, 0, 3000, true, false)]);
    assert!(row(&t, "b").is_empty());
}

#[test]
fn a_report_stamped_before_its_start_counts_as_no_time_instead_of_underflowing() {
    let (plan, mut records) = recorded();
    records[6].at_unix_ms = 1_000_000 + 1000;
    let t = build(&plan, &records, None).unwrap();
    assert_eq!(t.totals.stop_ms, 7500);
}
