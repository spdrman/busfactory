use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{trace, Input, Record, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_core::workflow::timeline::{build, Kind, Segment, Timeline};
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use serde_json::Value;

const CHAIN: &str = r#"
name = "read-chain"
description = "two reads"

[[step]]
id = "a"
agent = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"

[[step]]
id = "b"
agent = "explore"
requires = ["repo_read"]
prompt = "Look again: {{steps.a.summary}}"
on_fail = "retry:1"

[approvals]
required_for = ["repo_read"]
"#;

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("t", CHAIN).unwrap();
    compile(&wf, CHAIN, &agents, &Redactor::new()).unwrap()
}

fn drive(run: &mut Run, input: Input) {
    run.apply(input).unwrap();
}

fn recorded() -> (Value, Vec<Record>) {
    let plan = plan();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    for k in ["a", "b"] {
        drive(
            &mut run,
            Input::SetAccount {
                step: k.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            },
        );
    }
    let approve = |run: &mut Run, k: &str| {
        drive(
            run,
            Input::Approve {
                step: k.into(),
                by: "rom".into(),
            },
        )
    };
    let report = |run: &mut Run, k: &str, ok: bool| {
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
            run,
            Input::Report {
                step: k.into(),
                outcome,
            },
        )
    };
    drive(&mut run, Input::Advance);
    approve(&mut run, "a");
    drive(&mut run, Input::Advance);
    report(&mut run, "a", true);
    drive(&mut run, Input::Advance);
    approve(&mut run, "b");
    drive(&mut run, Input::Advance);
    report(&mut run, "b", false);
    drive(&mut run, Input::Advance);
    approve(&mut run, "a");
    drive(&mut run, Input::Advance);
    report(&mut run, "a", true);
    drive(&mut run, Input::Advance);
    approve(&mut run, "b");
    drive(&mut run, Input::Advance);
    report(&mut run, "b", true);
    let mut records = trace(root.path(), run.run_id(), run.attempt_id()).unwrap();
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

fn row<'a>(t: &'a Timeline, step: &str) -> &'a [Segment] {
    &t.rows.iter().find(|r| r.step == step).unwrap().segments
}

#[test]
fn a_finished_run_has_its_gate_queue_run_and_retry_segments_on_one_clock() {
    let (plan, records) = recorded();
    let t = build(&plan, &records, None).unwrap();
    assert_eq!(
        t.rows.iter().map(|r| r.step.as_str()).collect::<Vec<_>>(),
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
fn the_totals_give_wall_time_summed_step_time_and_the_parallelism_reached() {
    let (plan, records) = recorded();
    let t = build(&plan, &records, None).unwrap();
    assert_eq!(t.totals.wall_ms, 15000);
    assert_eq!(t.totals.step_ms, 10500);
    assert_eq!((t.totals.parallel, t.totals.widest), (1, 1));
    assert!(t.rows.iter().all(|r| r.critical));
}

#[test]
fn a_running_run_ends_its_open_segment_at_now() {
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
fn a_step_held_for_a_person_is_an_open_gate_segment() {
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
    assert_eq!(t.totals.step_ms, 7500);
}
