//! #531: the tools that let an attached agent start, watch, cancel and resume an attached workflow run
//! in the live session: attached_workflow_run, attached_workflow_status, attached_workflow_cancel and
//! attached_workflow_resume, behind --allow attach-run. They go down to the session as one request each
//! (the session owns the host, #530), start and resume ask the user first like workflow_run, and
//! workflow_run's own description points at them.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use busfactory_core::{AccountName, Redactor};
use busfactory_mcp::{Caps, ConfirmConfig, SessionLink};
use serde_json::{json, Value};

const SESSION: &str = "01JCABCDEF0123456789XYZABC";
const KEY: &str = "sk-test-ATTACHRUN-0123456789abcdef";
const TOOLS: [&str; 4] = [
    "attached_workflow_run",
    "attached_workflow_status",
    "attached_workflow_cancel",
    "attached_workflow_resume",
];

#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<Value>>,
    step: Mutex<Option<Value>>,
}

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": [{"id": SESSION}]}))
    }
    fn target(&self) -> Result<String, String> {
        Ok(SESSION.into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        if request["op"] == "capabilities" {
            return Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            );
        }
        self.sent.lock().unwrap().push(request.clone());
        match request["op"].as_str() {
            Some("next_step") => Ok(json!({"step": self.step.lock().unwrap().take()})),
            Some("attached_run") => Ok(json!({"run": "run-01A", "state": "running"})),
            Some("attached_run_status") => Ok(json!({"runs": [{"run": "run-01A", "steps": [
                {"step": "plan", "state": "done", "summary": format!("found {KEY}")},
                {"step": "build", "state": "running"}]}]})),
            _ => Ok(json!({"ok": true})),
        }
    }
}

fn server(
    flags: &[&str],
    redactor: Redactor,
) -> (busfactory_mcp::Server, busfactory_testkit::Xdg, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let mut caps = Caps::default();
    for f in flags {
        caps.allow(f).unwrap();
    }
    let (s, home) = common::server(caps, redactor);
    (s.with_session(fake.clone()), home, fake)
}

fn call(
    s: &busfactory_mcp::Server,
    tool: &str,
    a: Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    s.call(None, tool, a.as_object().cloned(), Instant::now())
}

fn names(s: &busfactory_mcp::Server) -> Vec<String> {
    s.tools().iter().map(|t| t.name.to_string()).collect()
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    serde_json::to_string(r).unwrap()
}

fn tool(s: &busfactory_mcp::Server, name: &str) -> rmcp::model::Tool {
    s.tools()
        .into_iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

#[test]
fn j531_the_four_tools_are_listed_only_with_attach_run() {
    let (on, ..) = server(&["attach-run"], Redactor::new());
    let n = names(&on);
    for t in TOOLS {
        assert!(
            n.contains(&t.to_owned()),
            "{t} with --allow attach-run: {n:?}"
        );
    }
    // attach alone is the pull leg: it does not start a run.
    let (attach, ..) = server(&["attach", "run", "session-status"], Redactor::new());
    for t in TOOLS {
        assert!(
            !names(&attach).contains(&t.to_owned()),
            "{t} without attach-run"
        );
        assert_eq!(
            call(&attach, t, json!({"name": "x"})).unwrap_err().code.0,
            -32602,
            "{t}"
        );
    }
    // The tools need a live session to talk to, like every attach tool.
    let (s, _home) = common::server(
        {
            let mut c = Caps::default();
            c.allow("attach-run").unwrap();
            c
        },
        Redactor::new(),
    );
    assert!(!names(&s).iter().any(|t| TOOLS.contains(&t.as_str())));
}

#[test]
fn j531_the_schemas_are_closed_and_say_what_each_tool_needs() {
    let (s, ..) = server(&["attach-run"], Redactor::new());
    let schema = |t: &str| Value::Object((*tool(&s, t).input_schema).clone());
    let run = schema("attached_workflow_run");
    assert_eq!(run["required"], json!(["name"]));
    assert_eq!(
        run["properties"]["name"]["pattern"],
        "^[a-z0-9][a-z0-9_-]{0,63}$"
    );
    assert_eq!(run["properties"]["input"]["type"], "string");
    assert_eq!(run["additionalProperties"], false);
    let status = schema("attached_workflow_status");
    assert_eq!(status["required"], json!([]));
    assert_eq!(status["properties"]["run"]["type"], "string");
    assert_eq!(status["additionalProperties"], false);
    assert_eq!(
        schema("attached_workflow_cancel")["required"],
        json!(["run"])
    );
    assert_eq!(
        schema("attached_workflow_resume")["required"],
        json!(["run_id"])
    );
    assert!(
        tool(&s, "attached_workflow_status")
            .annotations
            .unwrap()
            .read_only_hint
            == Some(true)
    );
    for t in [
        "attached_workflow_run",
        "attached_workflow_cancel",
        "attached_workflow_resume",
    ] {
        assert_eq!(
            tool(&s, t).annotations.unwrap().read_only_hint,
            Some(false),
            "{t}"
        );
    }
}

#[test]
fn j531_run_goes_down_as_one_request_with_the_input_redacted() {
    let redactor = Redactor::new();
    redactor.register(&AccountName("work".into()), KEY);
    let (s, _home, fake) = server(&["attach-run"], redactor);
    let r = call(
        &s,
        "attached_workflow_run",
        json!({"name": "xldatagrid-attached", "input": format!("ship it {KEY}")}),
    )
    .unwrap();
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(r.structured_content.as_ref().unwrap()["run"], "run-01A");
    let sent = fake.sent.lock().unwrap();
    let ask = sent
        .iter()
        .find(|q| q["op"] == "attached_run")
        .expect("an attached_run request");
    assert_eq!(ask["name"], "xldatagrid-attached");
    assert!(ask["input"].as_str().unwrap().starts_with("ship it "));
    assert!(!ask.to_string().contains(KEY), "the key went down: {ask}");
}

#[test]
fn j531_a_bad_call_is_refused_before_anything_goes_down() {
    let (s, _home, fake) = server(&["attach-run"], Redactor::new());
    for (t, a) in [
        ("attached_workflow_run", json!({})),
        ("attached_workflow_run", json!({"name": "ok", "extra": 1})),
        ("attached_workflow_cancel", json!({})),
        ("attached_workflow_resume", json!({})),
        ("attached_workflow_status", json!({"nope": 1})),
    ] {
        assert_eq!(
            call(&s, t, a.clone()).unwrap_err().code.0,
            -32602,
            "{t} {a}"
        );
    }
    // A name that is not a name is a failed call, as for workflow_run, and nothing is sent either.
    for name in ["Bad Name", "../x", ""] {
        let r = call(&s, "attached_workflow_run", json!({"name": name})).unwrap();
        assert_eq!(r.is_error, Some(true), "{name:?}");
        assert!(
            text(&r).contains("^[a-z0-9][a-z0-9_-]{0,63}$"),
            "{}",
            text(&r)
        );
    }
    assert!(fake
        .sent
        .lock()
        .unwrap()
        .iter()
        .all(|q| !q["op"].as_str().unwrap().starts_with("attached_")));
}

#[test]
fn j531_status_cancel_and_resume_are_one_request_each_and_the_answer_is_redacted() {
    let redactor = Redactor::new();
    redactor.register(&AccountName("work".into()), KEY);
    let (s, _home, fake) = server(&["attach-run"], redactor);
    let r = call(&s, "attached_workflow_status", json!({"run": "run-01A"})).unwrap();
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(
        !text(&r).contains(KEY),
        "a step summary carried the key: {}",
        text(&r)
    );
    assert_eq!(
        r.structured_content.as_ref().unwrap()["runs"][0]["steps"][1]["state"],
        "running"
    );
    call(&s, "attached_workflow_status", json!({})).unwrap();
    call(&s, "attached_workflow_cancel", json!({"run": "run-01A"})).unwrap();
    call(
        &s,
        "attached_workflow_resume",
        json!({"run_id": "01JCRUN0000000000000000001"}),
    )
    .unwrap();
    let sent = fake.sent.lock().unwrap();
    let ops: Vec<_> = sent
        .iter()
        .map(|q| q["op"].as_str().unwrap().to_owned())
        .filter(|o| o.starts_with("attached_"))
        .collect();
    assert_eq!(
        ops,
        [
            "attached_run_status",
            "attached_run_status",
            "attached_run_cancel",
            "attached_run_resume"
        ]
    );
    let status: Vec<_> = sent
        .iter()
        .filter(|q| q["op"] == "attached_run_status")
        .collect();
    assert_eq!(status[0]["run"], "run-01A");
    assert!(status[1].get("run").is_none_or(Value::is_null));
    assert_eq!(
        sent.iter()
            .find(|q| q["op"] == "attached_run_cancel")
            .unwrap()["run"],
        "run-01A"
    );
    assert_eq!(
        sent.iter()
            .find(|q| q["op"] == "attached_run_resume")
            .unwrap()["run_id"],
        "01JCRUN0000000000000000001"
    );
}

#[test]
fn j531_while_a_step_is_in_flight_starting_or_resuming_is_a_loop_but_watching_and_cancelling_are_not(
) {
    let (s, _home, fake) = server(&["attach", "attach-run"], Redactor::new());
    *fake.step.lock().unwrap() = Some(
        json!({"token": "st-01A", "name": "review", "prompt": "do it", "deadline_secs": 600, "lineage": []}),
    );
    call(&s, "next_step", json!({})).unwrap();
    let before = fake.sent.lock().unwrap().len();
    for (t, a) in [
        ("attached_workflow_run", json!({"name": "x"})),
        (
            "attached_workflow_resume",
            json!({"run_id": "01JCRUN0000000000000000001"}),
        ),
    ] {
        let r = call(&s, t, a).unwrap();
        assert_eq!(r.is_error, Some(true), "{t}");
        assert!(
            text(&r).contains("would loop (step st-01A is in flight on this attachment)"),
            "{t}: {}",
            text(&r)
        );
    }
    assert_eq!(
        fake.sent.lock().unwrap().len(),
        before,
        "a refused call sends nothing"
    );
    for (t, a) in [
        ("attached_workflow_status", json!({})),
        ("attached_workflow_cancel", json!({"run": "run-01A"})),
    ] {
        assert_ne!(
            call(&s, t, a).unwrap().is_error,
            Some(true),
            "{t} is not a loop"
        );
    }
}

#[test]
fn j531_a_start_and_a_resume_count_as_session_changes_and_status_does_not() {
    let (s, _home, _fake) = server(&["attach-run"], Redactor::new());
    for _ in 0..40 {
        call(&s, "attached_workflow_status", json!({})).unwrap();
    }
    let r = call(&s, "attached_workflow_run", json!({"name": "x"})).unwrap();
    assert_ne!(
        r.is_error,
        Some(true),
        "status polling used up the change budget: {}",
        text(&r)
    );
}

#[test]
fn j531_start_and_resume_ask_the_user_and_status_does_not() {
    let (s, _home, _fake) = server(&["attach-run"], Redactor::new());
    let s = s.with_confirm(ConfirmConfig::default());
    let form = s
        .confirmation_form("attached_workflow_run", &json!({"name": "ship"}))
        .expect("a form for a start");
    let schema = serde_json::to_value(&form).unwrap()["requestedSchema"].clone();
    assert_eq!(schema["properties"]["name"]["minLength"], 4);
    assert!(
        schema["properties"].get("max_cost_usd").is_none(),
        "an attached step has no cost cap (docs/MCP.md)"
    );
    assert!(s
        .confirmation_form(
            "attached_workflow_resume",
            &json!({"run_id": "01JCRUN0000000000000000001"})
        )
        .is_some());
    assert!(s
        .confirmation_form("attached_workflow_cancel", &json!({"run": "run-01A"}))
        .is_some());
    assert!(s
        .confirmation_form("attached_workflow_status", &json!({}))
        .is_none());
}

#[test]
fn j531_workflow_run_says_it_refuses_an_attached_workflow_and_names_the_new_tools() {
    let (s, ..) = server(&["run", "attach-run"], Redactor::new());
    let about = tool(&s, "workflow_run").description.unwrap().to_string();
    assert!(about.contains("attached"), "{about}");
    assert!(about.contains("attached_workflow_run"), "{about}");
}

#[test]
fn j531_resume_carries_the_reconcile_list_and_cancel_and_resume_say_cancel_is_final() {
    let (s, _home, fake) = server(&["attach-run"], Redactor::new());
    call(&s, "attached_workflow_resume", json!({"run_id": "01JCRUN0000000000000000001", "reconcile": [{"step": "find", "applied": true}, {"step": "say", "applied": false}]})).unwrap();
    let sent = fake.sent.lock().unwrap();
    let ask = sent
        .iter()
        .find(|q| q["op"] == "attached_run_resume")
        .unwrap();
    assert_eq!(
        ask["reconcile"],
        json!([{"step": "find", "applied": true}, {"step": "say", "applied": false}])
    );
    drop(sent);
    for bad in [
        json!([{"step": "x"}]),
        json!([{"applied": true}]),
        json!("x"),
    ] {
        assert_eq!(
            call(
                &s,
                "attached_workflow_resume",
                json!({"run_id": "r", "reconcile": bad})
            )
            .unwrap_err()
            .code
            .0,
            -32602
        );
    }
    let too_many: Vec<Value> = (0..65)
        .map(|i| json!({"step": format!("s{i}"), "applied": true}))
        .collect();
    assert_eq!(
        call(
            &s,
            "attached_workflow_resume",
            json!({"run_id": "r", "reconcile": too_many})
        )
        .unwrap_err()
        .code
        .0,
        -32602
    );
    let about = |t: &str| tool(&s, t).description.unwrap().to_string();
    assert!(
        about("attached_workflow_cancel").contains("final"),
        "{}",
        about("attached_workflow_cancel")
    );
    assert!(
        about("attached_workflow_resume").contains("went down"),
        "{}",
        about("attached_workflow_resume")
    );
}
