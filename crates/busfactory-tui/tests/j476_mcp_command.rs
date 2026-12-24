//! #476 (J6): the keyboard half of the capabilities. The TUI session holds the lock, the keyboard's
//! grants and each client's self-grants; `busfactory mcp` is a cache that asks over the control
//! socket. `/mcp allow|deny <cap> [client]`, `/mcp status`, `/mcp lock` and `/mcp unlock` are typed
//! at the keyboard, a client's change needs a client the keyboard accepted, and no line a client
//! sends through `session_command` reaches them.

use std::time::Instant;

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent};
use serde_json::{json, Value as Json};

fn rig() -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, true);
    r
}

fn deliver(r: &mut Rig, event: Remote) {
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
}

fn call_as(r: &mut Rig, client: &str, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    deliver(
        r,
        Remote::Call {
            client: client.into(),
            ask,
            reply: tx,
        },
    );
    rx.try_recv().expect("every call is answered at once")
}

fn type_line(r: &mut Rig, line: &str) -> Result<String, String> {
    let out = remote::keyboard(
        line,
        &mut r.app,
        &mut r.ui,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .expect("a /mcp line is the keyboard's");
    r.settle();
    out
}

fn keys(r: &mut Rig, codes: &[K]) {
    let events = codes
        .iter()
        .map(|k| Event::Key(KeyEvent::from(*k)))
        .collect();
    let mut input = busfactory_tui::input::Input::default();
    let mut ctrl_c = busfactory_tui::app::CtrlC::default();
    busfactory_tui::app::terminal_events(
        events,
        &mut r.app,
        &mut r.ui,
        &mut input,
        &mut ctrl_c,
        false,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap();
    r.settle();
}

fn log_rows(r: &Rig) -> Vec<(String, String)> {
    r.app
        .store
        .log_rows(200)
        .iter()
        .map(|row| {
            let f = |k: &str| get(row, k).and_then(as_str).unwrap_or("").to_owned();
            (f("actor"), f("text"))
        })
        .collect()
}

/// Accepts `client` at the keyboard the way J5 does and returns the token it is handed.
fn accepted(r: &mut Rig, client: &str) -> String {
    deliver(
        r,
        Remote::Connected {
            client: client.into(),
        },
    );
    let ask = Ask::Attach {
        claim: None,
        label: None,
        lineage: vec![],
        pid: Some(4123),
        cwd: Some("~/work/app".into()),
        requires: vec![],
        model: None,
        capacity: None,
    };
    call_as(r, client, ask.clone()).unwrap();
    let text = r
        .app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n");
    let at = text.rfind("code ").expect("a code on screen") + 5;
    let mut script: Vec<K> = text[at..at + 4].chars().map(K::Char).collect();
    script.push(K::Enter);
    keys(r, &script);
    let again = call_as(r, client, ask).unwrap();
    again["client_token"]
        .as_str()
        .expect("a token is handed on accept")
        .to_owned()
}

fn change(token: &str, cap: &str, on: bool) -> Ask {
    Ask::Capability {
        token: token.into(),
        capability: cap.into(),
        on,
    }
}

fn read(token: Option<&str>) -> Ask {
    Ask::Capabilities {
        token: token.map(str::to_owned),
        base: vec![],
        tools: vec![],
        depot: true,
    }
}

#[test]
fn j476_a_self_grant_shows_a_toast_and_an_audit_line_tagged_mcp() {
    let mut r = rig();
    let token = accepted(&mut r, "editor");
    assert!(r.ui.toast.is_none());
    let said = call_as(&mut r, "editor", change(&token, "run", true)).unwrap();
    assert_eq!(
        (
            said["capability"].as_str(),
            said["on"].as_bool(),
            said["changed"].as_bool()
        ),
        (Some("run"), Some(true), Some(true)),
        "{said}"
    );
    let toast = r.ui.toast.as_ref().map(|t| t.0.clone()).expect("a toast");
    assert!(toast.contains("editor") && toast.contains("run"), "{toast}");
    assert!(
        r.text().contains("editor allowed run"),
        "the toast is on the screen: {}",
        r.text()
    );
    let line = log_rows(&r)
        .into_iter()
        .find(|(actor, text)| actor == "mcp" && text.starts_with("editor:") && text.contains("run"))
        .expect("a log line tagged mcp with the client name");
    assert!(line.1.contains("allowed"), "{line:?}");
    // The client's own view has it, another client's does not.
    let mine = call_as(&mut r, "editor", read(Some(&token))).unwrap();
    assert_eq!(mine["own"], json!(["run"]), "{mine}");
    // A client that was not accepted, a wrong token and a keyboard-only capability are refused, with no toast.
    r.ui.toast = None;
    let before = log_rows(&r).len();
    assert!(call_as(&mut r, "stranger", change("tok", "run", true))
        .unwrap_err()
        .contains("not accepted"));
    assert!(call_as(&mut r, "editor", change("wrong", "write", true))
        .unwrap_err()
        .contains("not accepted"));
    for cap in ["permission", "attach", "present", "depot-control"] {
        let why = call_as(&mut r, "editor", change(&token, cap, true)).unwrap_err();
        assert!(
            why.contains("keyboard") && why.contains(&format!("/mcp allow {cap}")),
            "{cap}: {why}"
        );
    }
    assert!(call_as(&mut r, "editor", change(&token, "teleport", true))
        .unwrap_err()
        .contains("not a capability"));
    assert!(r.ui.toast.is_none(), "a refusal is no toast");
    assert!(
        log_rows(&r).len() > before,
        "a refusal is on the screen too"
    );
    // The keyboard takes it back, and says so.
    type_line(&mut r, "/mcp deny run editor").unwrap();
    assert_eq!(
        call_as(&mut r, "editor", read(Some(&token))).unwrap()["own"],
        json!([])
    );
}

#[test]
fn j476_mcp_lock_at_the_keyboard_makes_capability_allow_refuse_over_the_socket() {
    let mut r = rig();
    let token = accepted(&mut r, "editor");
    assert!(type_line(&mut r, "/mcp lock").unwrap().contains("locked"));
    for on in [true, false] {
        let why = call_as(&mut r, "editor", change(&token, "run", on)).unwrap_err();
        assert!(
            why.contains("locked") && why.contains("/mcp unlock"),
            "{why}"
        );
    }
    let state = call_as(&mut r, "editor", read(Some(&token))).unwrap();
    assert_eq!(
        (state["locked"].as_bool(), state["own"].clone()),
        (Some(true), json!([])),
        "{state}"
    );
    assert!(type_line(&mut r, "/mcp status").unwrap().contains("locked"));
    assert!(type_line(&mut r, "/mcp unlock")
        .unwrap()
        .contains("unlocked"));
    call_as(&mut r, "editor", change(&token, "run", true)).unwrap();
    assert_eq!(
        call_as(&mut r, "editor", read(Some(&token))).unwrap()["locked"],
        false
    );
}

#[test]
fn j476_mcp_status_matches_tools_list() {
    let mut r = rig();
    let token = accepted(&mut r, "editor");
    let report = |r: &mut Rig, base: &[&str], tools: &[&str]| {
        let ask = Ask::Capabilities {
            token: Some(token.clone()),
            base: base.iter().map(|s| s.to_string()).collect(),
            tools: tools.iter().map(|s| s.to_string()).collect(),
            depot: true,
        };
        call_as(r, "editor", ask).unwrap()
    };
    report(
        &mut r,
        &["write"],
        &[
            "workflow_list",
            "capability_list",
            "capability_allow",
            "capability_deny",
            "workflow_create",
        ],
    );
    let state = type_line(&mut r, "/mcp allow run").unwrap();
    assert!(state.contains("run"), "{state}");
    let seen = report(
        &mut r,
        &["write"],
        &[
            "workflow_list",
            "capability_list",
            "workflow_create",
            "workflow_run",
        ],
    );
    assert_eq!(seen["allowed"], json!(["run"]), "{seen}");
    let status = type_line(&mut r, "/mcp status").unwrap();
    for cap in [
        "write",
        "gates",
        "run",
        "session-list",
        "session-status",
        "session-send",
        "session-command",
        "session-cancel",
        "session-transcript",
        "permission",
        "attach",
        "present",
        "depot-control",
    ] {
        assert!(status.contains(cap), "{cap} in {status}");
    }
    assert!(
        status.contains("write: on") && status.contains("run: on") && status.contains("gates: off"),
        "{status}"
    );
    for tool in [
        "workflow_list",
        "capability_list",
        "workflow_create",
        "workflow_run",
    ] {
        assert!(
            status.contains(tool),
            "{tool} is in tools/list, so status says so: {status}"
        );
    }
    assert!(
        !status.contains("capability_allow"),
        "a tool that is no longer listed is not in status: {status}"
    );
    // gates needs write, and denying write takes gates with it.
    assert!(type_line(&mut r, "/mcp deny write").is_ok());
    assert!(type_line(&mut r, "/mcp allow gates")
        .unwrap_err()
        .contains("write"));
    assert!(type_line(&mut r, "/mcp allow teleport")
        .unwrap_err()
        .contains("session-list"));
    assert!(type_line(&mut r, "/mcp").unwrap_err().contains("allow"));
}

#[test]
fn j476_a_client_cannot_send_mcp_lines_through_session_command() {
    let mut r = rig();
    let token = accepted(&mut r, "editor");
    type_line(&mut r, "/mcp lock").unwrap();
    for line in [
        "/mcp unlock",
        "/mcp allow run",
        "/mcp allow permission",
        "/mcp deny run editor",
        "/mcp lock",
        "/mcp status",
        "  /mcp   unlock ",
    ] {
        let why = call_as(&mut r, "editor", Ask::Command { line: line.into() }).unwrap_err();
        assert!(
            why.contains("/mcp") && why.contains("keyboard"),
            "{line}: {why}"
        );
    }
    let state = call_as(&mut r, "editor", read(Some(&token))).unwrap();
    assert_eq!(
        state["locked"], true,
        "a client must not unlock itself: {state}"
    );
    assert_eq!(state["allowed"], json!([]));
    // Nor as a prompt, nor as a cancel target.
    assert!(call_as(
        &mut r,
        "editor",
        Ask::Send {
            text: "/mcp unlock".into()
        }
    )
    .is_err());
    assert_eq!(
        call_as(&mut r, "editor", read(Some(&token))).unwrap()["locked"],
        true
    );
}
