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
        outcome: Outcome::Completed {
            artifact_valid: true,
        },
    })
    .unwrap();
    let seen = peek(root.path(), run.run_id()).unwrap();
    let sessions = BTreeMap::from([("look".to_owned(), "claude-a".to_owned())]);
    routing(&plan, &seen, &sessions, &[], &[], reports)
        .render(true)
        .join("\n")
}

fn finished_step(reported: Option<Reported>, calls: usize) -> Value {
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
fn a_reporting_attached_step_shows_its_tool_calls_and_tokens_in_the_matrix() {
    let row = finished_step(
        Some(Reported {
            input_tokens: Some(1200),
            output_tokens: Some(340),
            model: None,
        }),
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
    assert!(
        text.contains("tool calls not reported, tokens not reported, cost not reported"),
        "{text}"
    );
    assert!(
        !text.contains("tool calls 0") && !text.contains("tokens 0"),
        "{text}"
    );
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
    for (step, calls) in [("second", 5), ("first", 1)] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            busfactory_core::attach::Dispatch::Step {
                name: "explore".into(),
                prompt: "go".into(),
                within: Duration::from_secs(60),
                session: None,
                about: Some(busfactory_core::attach::About {
                    run: "r".into(),
                    workflow: "same".into(),
                    step: step.into(),
                }),
                reply,
            },
            now,
        );
        let token = a.steps().last().unwrap().token.clone();
        a.next_step("claude-a", now).unwrap();
        for _ in 0..calls {
            a.tool_call("claude-a", &token, "Read", now).unwrap();
        }
        a.step_result("claude-a", &token, "done", "ok", now)
            .unwrap();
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
        run.apply(Input::SetAccount {
            step: step.into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
        run.apply(Input::Advance).unwrap();
        run.apply(Input::Report {
            step: step.into(),
            outcome: Outcome::Completed {
                artifact_valid: true,
            },
        })
        .unwrap();
    }
    let seen = peek(root.path(), run.run_id()).unwrap();
    let sessions = BTreeMap::new();
    let lines: Vec<String> =
        routing(&plan, &seen, &sessions, &[], &[], &same_agent_rows()).render(true);
    let at = |step: &str| lines.iter().position(|l| l == step).unwrap();
    assert!(
        lines[at("first") + 1..at("second")]
            .join("\n")
            .contains("tool calls 1"),
        "{lines:?}"
    );
    assert!(
        lines[at("second") + 1..]
            .join("\n")
            .contains("tool calls 5"),
        "{lines:?}"
    );
}

#[test]
fn an_attached_step_with_no_report_row_at_all_says_not_reported() {
    let text = matrix_lines(&[]);
    assert!(
        text.contains("tool calls not reported, tokens not reported, cost not reported"),
        "{text}"
    );
}

#[test]
fn the_step_end_line_for_the_run_output_carries_the_counts_or_not_reported() {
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
    let silent = a
        .steps()
        .iter()
        .find(|s| s.token == token)
        .unwrap()
        .telemetry_line();
    assert_eq!(
        silent,
        "tool calls not reported, tokens not reported, cost not reported"
    );
    a.tool_call("claude-a", &token, "Read", now).unwrap();
    a.report_usage(
        "claude-a",
        &token,
        &Reported {
            input_tokens: Some(7),
            output_tokens: Some(3),
            model: None,
        },
        now,
    )
    .unwrap();
    let line = a
        .steps()
        .iter()
        .find(|s| s.token == token)
        .unwrap()
        .telemetry_line();
    assert_eq!(line, "tool calls 1, tokens 7 in, 3 out, cost not reported");
}

const LANES: &str = r#"name = "lanes"
description = "three attached lanes"

[[step]]
id = "start"
agent = "plan"
runtime = "attached"
requires = ["repo_read"]
prompt = "Plan: {{input}}"

[[step]]
id = "l1"
agent = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "One: {{steps.start.summary}}"

[[step]]
id = "l2"
agent = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "Two: {{steps.start.summary}}"

[[step]]
id = "l3"
agent = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "Three: {{steps.start.summary}}"

[[step]]
id = "join"
agent = "plan"
runtime = "attached"
requires = ["repo_read"]
prompt = "Join: {{steps.l1.summary}} {{steps.l2.summary}} {{steps.l3.summary}}"

[limits]
max_parallel = 4

[[route]]
from = "start"
to = "l1"

[[route]]
from = "start"
to = "l2"

[[route]]
from = "start"
to = "l3"

[[route]]
from = "l1"
to = "join"

[[route]]
from = "l2"
to = "join"

[[route]]
from = "l3"
to = "join"
"#;

fn lane_rows() -> Vec<Value> {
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
    for (step, agent) in [
        ("start", "plan"),
        ("l1", "explore"),
        ("l2", "explore"),
        ("l3", "explore"),
        ("join", "plan"),
    ] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            busfactory_core::attach::Dispatch::Step {
                name: agent.into(),
                prompt: "go".into(),
                within: Duration::from_secs(60),
                session: None,
                about: Some(busfactory_core::attach::About {
                    run: "r".into(),
                    workflow: "lanes".into(),
                    step: step.into(),
                }),
                reply,
            },
            now,
        );
        let token = a.steps().last().unwrap().token.clone();
        a.next_step("claude-a", now).unwrap();
        if step == "l1" {
            a.tool_call("claude-a", &token, "Read", now).unwrap();
            let usage = Reported {
                input_tokens: Some(1200),
                output_tokens: Some(340),
                model: None,
            };
            a.report_usage("claude-a", &token, &usage, now).unwrap();
        }
        a.step_result("claude-a", &token, "done", "ok", now)
            .unwrap();
    }
    a.steps().iter().map(|s| s.row()).collect()
}

#[test]
fn lanes_that_reported_nothing_are_not_counted_as_zero_in_the_collapsed_row() {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("lanes", LANES).unwrap();
    let plan = compile(&wf, LANES, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    let done = || Outcome::Completed {
        artifact_valid: true,
    };
    for step in ["start", "l1", "l2", "l3", "join"] {
        run.apply(Input::SetAccount {
            step: step.into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        step: "start".into(),
        outcome: done(),
    })
    .unwrap();
    run.apply(Input::Advance).unwrap();
    for lane in ["l1", "l2", "l3"] {
        run.apply(Input::Report {
            step: lane.into(),
            outcome: done(),
        })
        .unwrap();
    }
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        step: "join".into(),
        outcome: done(),
    })
    .unwrap();
    let seen = peek(root.path(), run.run_id()).unwrap();
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[], &lane_rows());
    let opened = m.render(true);
    let at = |step: &str| opened.iter().position(|l| l == step).unwrap();
    assert!(
        opened[at("l1") + 2].contains("tool calls 1, tokens 1200 in, 340 out"),
        "{opened:?}"
    );
    let collapsed = m.render(false);
    let group = collapsed
        .iter()
        .position(|l| l.contains("Ctrl+O opens"))
        .unwrap();
    assert!(collapsed[group + 1].contains("3x"), "{collapsed:?}");
    assert_eq!(
        collapsed[group + 2].trim(),
        "tool calls not reported, tokens not reported, cost not reported",
        "{collapsed:?}"
    );
}
