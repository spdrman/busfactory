use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Reported};
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{peek, Input, Run};
use busfactory_core::workflow::matrix::routing;
use busfactory_core::workflow::sched::Outcome;
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use serde_json::Value;

const TWO: &str = r#"name = "two"
description = "one attached step"

[[step]]
id = "look"
agent = "explore"
runtime = "attached"
prompt = "Look at {{input}}"
"#;

fn matrix_lines(reports: &[Value]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("two", TWO).unwrap();
    let plan = compile(&wf, TWO, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        step: "look".into(),
        outcome: Outcome::Completed { artifact_valid: true },
    })
    .unwrap();
    let seen = peek(root.path(), run.run_id()).unwrap();
    let sessions = BTreeMap::from([("look".to_owned(), "claude-a".to_owned())]);
    routing(&plan, &seen, &sessions, &[], &[], reports).render(true).join("\n")
}

fn finished_step(reported: Option<Reported>, calls: usize) -> Value {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach("claude-a", None, &[], (None, None, None, None), &[], None, now)
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    let token = a.dispatch(None, "explore", "go", Duration::from_secs(60), now).unwrap();
    a.next_step("claude-a", now).unwrap();
    for _ in 0..calls {
        a.tool_call("claude-a", &token, "Read", now).unwrap();
    }
    if let Some(r) = reported {
        a.report_usage("claude-a", &token, &r, now).unwrap();
    }
    a.step_result("claude-a", &token, "done", "ok", now).unwrap();
    a.steps().iter().find(|s| s.token == token).unwrap().row()
}

#[test]
fn a_reporting_attached_step_shows_its_tool_calls_and_tokens_in_the_matrix() {
    let row = finished_step(
        Some(Reported { input_tokens: Some(1200), output_tokens: Some(340), model: None }),
        2,
    );
    let text = matrix_lines(&[row]);
    assert!(text.contains("tool calls 2"), "{text}");
    assert!(text.contains("tokens 1200 in, 340 out"), "{text}");
    assert!(text.contains("cost not reported"), "{text}");
    assert!(!text.contains("tokens not reported"), "{text}");
}

#[test]
fn a_silent_attached_step_says_not_reported_in_the_matrix_never_a_zero() {
    let row = finished_step(None, 0);
    let text = matrix_lines(&[row]);
    assert!(text.contains("tool calls not reported, tokens not reported, cost not reported"), "{text}");
    assert!(!text.contains("tool calls 0") && !text.contains("tokens 0"), "{text}");
}

const SAME_AGENT: &str = r#"name = "same"
description = "two attached steps of one agent"

[[step]]
id = "first"
agent = "explore"
runtime = "attached"
prompt = "One {{input}}"

[[step]]
id = "second"
agent = "explore"
runtime = "attached"
prompt = "Two {{steps.first.summary}}"

[[route]]
from = "first"
to = "second"
"#;

fn same_agent_rows() -> Vec<Value> {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach("claude-a", None, &[], (None, None, None, None), &[], None, now)
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    for (step, calls) in [("second", 5), ("first", 1)] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            busfactory_core::attach::Dispatch::Step {
                name: "explore".into(),
                prompt: "go".into(),
                within: Duration::from_secs(60),
                session: None,
                about: Some(busfactory_core::attach::About { run: "r".into(), workflow: "same".into(), step: step.into() }),
                reply,
            },
            now,
        );
        let token = a.steps().last().unwrap().token.clone();
        a.next_step("claude-a", now).unwrap();
        for _ in 0..calls {
            a.tool_call("claude-a", &token, "Read", now).unwrap();
        }
        a.step_result("claude-a", &token, "done", "ok", now).unwrap();
    }
    a.steps().iter().map(|s| s.row()).collect()
}

#[test]
fn two_attached_steps_of_one_agent_keep_their_own_numbers_by_step_id() {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("same", SAME_AGENT).unwrap();
    let plan = compile(&wf, SAME_AGENT, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    for step in ["first", "second"] {
        run.apply(Input::SetAccount { step: step.into(), provider: "anthropic".into(), account: "main".into() }).unwrap();
        run.apply(Input::Advance).unwrap();
        run.apply(Input::Report { step: step.into(), outcome: Outcome::Completed { artifact_valid: true } }).unwrap();
    }
    let seen = peek(root.path(), run.run_id()).unwrap();
    let sessions = BTreeMap::new();
    let lines: Vec<String> = routing(&plan, &seen, &sessions, &[], &[], &same_agent_rows()).render(true);
    let at = |step: &str| lines.iter().position(|l| l == step).unwrap();
    assert!(lines[at("first") + 1..at("second")].join("\n").contains("tool calls 1"), "{lines:?}");
    assert!(lines[at("second") + 1..].join("\n").contains("tool calls 5"), "{lines:?}");
}

#[test]
fn an_attached_step_with_no_report_row_at_all_says_not_reported() {
    let text = matrix_lines(&[]);
    assert!(text.contains("tool calls not reported, tokens not reported, cost not reported"), "{text}");
}

#[test]
fn the_step_end_line_for_the_run_output_carries_the_counts_or_not_reported() {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach("claude-a", None, &[], (None, None, None, None), &[], None, now)
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    let token = a.dispatch(None, "explore", "go", Duration::from_secs(60), now).unwrap();
    a.next_step("claude-a", now).unwrap();
    let silent = a.steps().iter().find(|s| s.token == token).unwrap().telemetry_line();
    assert_eq!(silent, "tool calls not reported, tokens not reported, cost not reported");
    a.tool_call("claude-a", &token, "Read", now).unwrap();
    a.report_usage(
        "claude-a",
        &token,
        &Reported { input_tokens: Some(7), output_tokens: Some(3), model: None },
        now,
    )
    .unwrap();
    let line = a.steps().iter().find(|s| s.token == token).unwrap().telemetry_line();
    assert_eq!(line, "tool calls 1, tokens 7 in, 3 out, cost not reported");
}
