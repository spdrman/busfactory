//! #531, the session's side of the attached-run tools: the four asks an attached agent sends
//! (start, status, cancel, resume) are the accepted attachment's and nobody else's, and they need the
//! session to have been started with --control-attach. What a start does with a workflow once the
//! session takes it is the run host of #530.

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use serde_json::Value as Json;

mod common;
use common::*;

fn rig(attach: bool) -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(attach, false);
    r
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call { client: "editor".into(), ask, reply: tx };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| app.step(m)).unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
}

fn log_text(r: &Rig) -> String {
    r.app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

fn attach_and_accept(r: &mut Rig) {
    let event = Remote::Connected { client: "editor".into() };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| app.step(m)).unwrap();
    call(
        r,
        Ask::Attach { claim: None, label: None, lineage: vec![], pid: Some(4123), cwd: None, requires: vec![], model: None },
    )
    .unwrap();
    let log = log_text(r);
    let at = log.rfind("code ").unwrap() + 5;
    let line = format!("/attach accept {}", &log[at..at + 4]);
    remote::keyboard(&line, &mut r.app, &mut r.ui, std::time::Instant::now(), &mut |app, m| app.step(m))
        .unwrap()
        .unwrap();
    r.settle();
}

fn asks() -> [Ask; 4] {
    [
        Ask::AttachedRun { name: "all-attached".into(), input: "go".into() },
        Ask::AttachedRunStatus { run: None },
        Ask::AttachedRunCancel { run: "run-01A".into() },
        Ask::AttachedRunResume { run_id: "01JCRUN0000000000000000001".into() },
    ]
}

#[test]
fn j531_a_client_that_never_attached_cannot_start_watch_cancel_or_resume() {
    let mut r = rig(true);
    for ask in asks() {
        let why = call(&mut r, ask).unwrap_err();
        assert!(why.contains("not attached"), "{why}");
    }
}

#[test]
fn j531_a_session_without_control_attach_refuses_all_four() {
    let mut r = rig(false);
    for ask in asks() {
        let why = call(&mut r, ask).unwrap_err();
        assert!(why.contains("--control-attach"), "{why}");
    }
}

#[test]
fn j531_status_of_an_accepted_client_with_no_run_is_an_empty_list_not_an_error() {
    let mut r = rig(true);
    attach_and_accept(&mut r);
    let out = call(&mut r, Ask::AttachedRunStatus { run: None }).unwrap();
    assert_eq!(out["runs"], serde_json::json!([]));
    let why = call(&mut r, Ask::AttachedRunStatus { run: Some("run-nope".into()) }).unwrap_err();
    assert!(why.contains("no run"), "{why}");
}

#[test]
fn j531_a_start_of_a_workflow_that_does_not_exist_is_refused_and_logged_with_the_client() {
    let mut r = rig(true);
    attach_and_accept(&mut r);
    let why = call(&mut r, Ask::AttachedRun { name: "no-such-workflow".into(), input: String::new() }).unwrap_err();
    assert!(why.contains("no-such-workflow"), "{why}");
    assert!(log_text(&r).contains("attached (editor)"), "{}", log_text(&r));
}
