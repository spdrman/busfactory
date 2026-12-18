use std::collections::BTreeMap;

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{peek, Input, Run};
use busfactory_core::workflow::matrix::routing;
use busfactory_core::workflow::sched::{Action, Outcome};
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use serde_json::{json, Value};

const FAN: &str = r#"
name = "fan"
description = "one planner, three lanes, a join"

[[step]]
id = "start"
agent = "plan"
prompt = "Plan: {{input}}"

[[step]]
id = "l1"
agent = "explore"
requires = ["repo_read"]
prompt = "One: {{steps.start.summary}}"

[[step]]
id = "l2"
agent = "explore"
requires = ["repo_read"]
on_fail = "retry:1"
prompt = "Two: {{steps.start.summary}}"

[[step]]
id = "l3"
agent = "explore"
requires = ["repo_read"]
prompt = "Three: {{steps.start.summary}}"

[[step]]
id = "join"
agent = "plan"
prompt = "Join: {{steps.l1.summary}} {{steps.l2.summary}} {{steps.l3.summary}}"
"#;

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("fan", FAN).unwrap();
    let mut plan = compile(&wf, FAN, &agents, &Redactor::new()).unwrap();
    let decisions = plan["jev"]["decisions"].as_array_mut().unwrap();
    let l3 = decisions.iter_mut().find(|d| d["step"] == "l3").unwrap();
    l3["request"]["candidates"] = json!(["cli.claude", "busfactory"]);
    plan
}

fn starts(run: &mut Run) -> Vec<String> {
    let actions = run.apply(Input::Advance).unwrap();
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Start { step, .. } => Some(step.clone()),
            Action::Stop { .. } => None,
        })
        .collect()
}

fn accounts(run: &mut Run, keys: &[&str]) {
    for k in keys {
        run.apply(Input::SetAccount {
            step: (*k).into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
}

fn report(run: &mut Run, step: &str, outcome: Outcome) {
    run.apply(Input::Report {
        step: step.into(),
        outcome,
    })
    .unwrap();
}

fn done() -> Outcome {
    Outcome::Completed {
        artifact_valid: true,
    }
}

fn finished_run(root: &std::path::Path) -> (uuid::Uuid, Value) {
    let plan = plan();
    let mut run = Run::create(root, &plan).unwrap();
    accounts(&mut run, &["start", "l1", "l2", "l3", "join"]);
    run.apply(Input::CapParallel { n: 4 }).unwrap();
    assert_eq!(starts(&mut run), ["start"]);
    report(&mut run, "start", done());
    let lanes = starts(&mut run);
    assert_eq!(lanes.len(), 3, "{lanes:?}");
    report(&mut run, "l1", done());
    report(
        &mut run,
        "l2",
        Outcome::Failed {
            retryable: true,
            reason: "timeout".into(),
        },
    );
    report(&mut run, "l3", done());
    assert_eq!(starts(&mut run), ["l2"]);
    report(&mut run, "l2", done());
    assert_eq!(starts(&mut run), ["join"]);
    report(&mut run, "join", done());
    (run.run_id(), plan)
}

#[test]
fn a_fan_out_run_with_a_retry_and_a_routed_step_collapses_to_one_row_and_marks_both() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_run(root.path());
    let seen = peek(root.path(), id).unwrap();
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[]);
    let text = m.render(false).join("\n");
    assert!(text.starts_with("routing matrix: fan (completed)"), "{text}");
    assert!(
        text.contains("l1 to l3: 3 steps (3 rows, Ctrl+O opens)"),
        "{text}"
    );
    assert!(
        text.contains("explore · unset · busfactory: 2x, under 1s, tokens not reported, cost not reported, 1 rerun"),
        "{text}"
    );
    assert!(text.contains("~ routed"), "{text}");
    assert!(!text.contains("tokens 0") && !text.contains("cost 0"), "{text}");
}

#[test]
fn opening_the_fan_out_lists_each_lane_and_only_the_retried_one_has_a_rerun() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_run(root.path());
    let seen = peek(root.path(), id).unwrap();
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[]);
    let lines = m.render(true);
    let at = |step: &str| lines.iter().position(|l| l == step).unwrap();
    assert!(lines[at("l2") + 1].contains("2x") && lines[at("l2") + 1].contains("1 rerun"));
    assert!(!lines[at("l1") + 1].contains("rerun"));
    assert!(lines[at("l3") + 1].contains("~ routed"));
    assert!(!lines[at("l1") + 1].contains("~ routed"));
}

#[test]
fn attached_steps_name_their_session_and_the_pool_strip_shows_what_is_in_use() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_run(root.path());
    let seen = peek(root.path(), id).unwrap();
    let sessions = BTreeMap::from([("join".to_owned(), "claude-a".to_owned())]);
    let pool = [json!({"name": "claude-a", "capacity": 4}), json!({"name": "claude-b", "capacity": 2})];
    let queue = [json!({"step": "plan", "state": "running", "session": "claude-a"})];
    let m = routing(&plan, &seen, &sessions, &pool, &queue);
    let text = m.render(true).join("\n");
    assert!(text.contains("pool: claude-a 1/4 in use, claude-b 0/2 in use"), "{text}");
}
