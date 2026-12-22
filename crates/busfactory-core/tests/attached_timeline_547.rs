use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Reported};
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::timeline::{Kind, Row, Segment, Timeline, Totals};
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use serde_json::Value;

const TWO: &str = r#"name = "two"
description = "one attached, one not"

[[step]]
id = "look"
agent = "explore"
runtime = "attached"
prompt = "Look at {{input}}"

[[step]]
id = "write"
agent = "plan"
prompt = "Write: {{steps.look.summary}}"

[[route]]
from = "look"
to = "write"
"#;

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("two", TWO).unwrap();
    compile(&wf, TWO, &agents, &Redactor::new()).unwrap()
}

fn chart() -> Timeline {
    let row = |step: &str| Row {
        step: step.into(),
        critical: false,
        segments: vec![Segment {
            kind: Kind::Run,
            attempt: 1,
            start_ms: 0,
            end_ms: 100,
            open: false,
            failed: false,
        }],
        telemetry: None,
    };
    Timeline {
        rows: vec![row("look"), row("write")],
        totals: Totals {
            wall_ms: 100,
            step_ms: 100,
            parallel: 1,
            widest: 1,
        },
    }
}

fn step_row(reported: Option<Reported>, calls: usize) -> Value {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    let token = a
        .dispatch(None, "explore", "go", Duration::from_secs(60), now)
        .unwrap();
    a.next_step("claude-a", now).unwrap();
    for _ in 0..calls {
        a.tool_call("claude-a", &token, "Read", now).unwrap();
    }
    if let Some(r) = reported {
        a.report_usage("claude-a", &token, &r, now).unwrap();
    }
    a.step_result("claude-a", &token, "done", "ok", now)
        .unwrap();
    a.steps().iter().find(|s| s.token == token).unwrap().row()
}

#[test]
fn an_attached_row_gets_its_reported_counts_and_a_plain_row_gets_nothing() {
    let mut tl = chart();
    let row = step_row(
        Some(Reported {
            input_tokens: Some(900),
            output_tokens: Some(100),
            model: None,
        }),
        3,
    );
    tl.attach_telemetry(&plan(), &[row]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls 3, tokens 900 in, 100 out, cost not reported")
    );
    assert_eq!(tl.rows[1].telemetry, None);
}

#[test]
fn rows_are_matched_by_step_id_so_one_agent_twice_cannot_swap_numbers() {
    let mut tl = chart();
    let mut plan = plan();
    plan["steps"][1]["runtime"] = serde_json::json!("attached");
    plan["steps"][1]["agent"] = serde_json::json!("explore");
    let rows = [("write", 5), ("look", 1)].map(|(step, calls)| {
        let mut r = step_row(None, calls);
        r["step"] = serde_json::json!(step);
        r["workflow"] = serde_json::json!("two");
        r
    });
    tl.attach_telemetry(&plan, &rows);
    assert!(tl.rows[0]
        .telemetry
        .as_deref()
        .unwrap()
        .starts_with("tool calls 1,"));
    assert!(tl.rows[1]
        .telemetry
        .as_deref()
        .unwrap()
        .starts_with("tool calls 5,"));
}

#[test]
fn an_attached_row_with_nothing_reported_says_not_reported() {
    let mut tl = chart();
    tl.attach_telemetry(&plan(), &[step_row(None, 0)]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls not reported, tokens not reported, cost not reported")
    );
}

#[test]
fn an_attached_row_with_no_step_row_yet_says_not_reported() {
    let mut tl = chart();
    tl.attach_telemetry(&plan(), &[]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls not reported, tokens not reported, cost not reported")
    );
}
