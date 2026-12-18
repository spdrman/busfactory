//! #544: a live run's rows say how long each step has been in its state and how often it started,
//! and an attached step that no session has taken yet reads as queued, not as running.

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::distribution::{plan_with_roster, place_sessions};
use busfactory_core::workflow::durable::{watch, Input, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use serde_json::{json, Value};

const READ_CHAIN: &str = r#"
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
"#;

const POOL: &str = include_str!("../../../fixtures/workflows/attached/pool-fanout.toml");

fn row<'a>(view: &'a Value, key: &str) -> &'a Value {
    view["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step"] == key)
        .unwrap_or_else(|| panic!("no {key} in {view}"))
}

#[test]
fn j544_a_rerun_step_says_how_often_it_started_and_since_when_it_is_in_its_state() {
    let agents = {
        let dir = tempfile::tempdir().unwrap();
        discover(None, dir.path(), None, &[], &[]).unwrap().agents
    };
    let wf = Workflow::parse("t", READ_CHAIN).unwrap();
    let plan = compile(&wf, READ_CHAIN, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    let id = run.run_id().to_string();
    for step in ["a", "b"] {
        run.apply(Input::SetAccount {
            step: step.into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
    let ok = Outcome::Completed { artifact_valid: true };
    let timeout = Outcome::Failed { retryable: true, reason: "timeout".into() };
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report { step: "a".into(), outcome: ok.clone() }).unwrap();
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report { step: "b".into(), outcome: timeout }).unwrap();
    run.apply(Input::Advance).unwrap();
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let (_, view) = watch(root.path(), &id).unwrap();
    let a = row(&view, "a");
    assert_eq!(a["attempts"], 2, "{view}");
    assert_eq!(row(&view, "b")["attempts"], 1, "{view}");
    let since = a["since_ms"].as_u64().unwrap_or_else(|| panic!("no since_ms: {view}"));
    assert!(since > 0 && since <= before, "{view}");
}

#[test]
fn j544_an_attached_step_no_session_holds_yet_is_queued_and_the_one_a_session_holds_is_running() {
    let roster = ["explore", "plan"].map(|n| n.parse().unwrap());
    let plan = plan_with_roster(POOL, "pool-fanout", &roster).unwrap();
    let mut rows = vec![
        json!({"step": "lane-a", "agent": "explore", "status": "running"}),
        json!({"step": "lane-b", "agent": "explore", "status": "running"}),
        json!({"step": "split", "agent": "plan", "status": "done"}),
    ];
    let queue = vec![
        json!({"step": "explore", "state": "running", "session": "claude-a", "attempts": 1}),
        json!({"step": "explore", "state": "queued", "session": null, "attempts": 0}),
    ];
    place_sessions(&mut rows, &plan, queue);
    assert_eq!(rows[0]["status"], "running");
    assert_eq!(rows[0]["session"], "claude-a");
    assert_eq!(rows[1]["status"], "queued", "{rows:?}");
    assert!(rows[1]["session"].is_null());
    assert_eq!(rows[2]["status"], "done");
}
