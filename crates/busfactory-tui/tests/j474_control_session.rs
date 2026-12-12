//! #474 (J5): the control session at runtime. The three control flags switch on and off in the
//! running session, an MCP connect request opens a pop-up over the screen (Enter accepts, Esc
//! refuses) without touching the prompt line, an accepted client stays accepted until busfactory
//! exits (by client name plus the token it was handed), `/attach list` shows who is accepted and
//! `/attach revoke` ends one at once.

use std::time::Instant;

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent};
use serde_json::Value as Json;

fn rig(attach: bool, present: bool) -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(attach, present);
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

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    call_as(r, "editor", ask)
}

fn connect_as(r: &mut Rig, client: &str) {
    deliver(
        r,
        Remote::Connected {
            client: client.into(),
        },
    );
}

fn disconnect_as(r: &mut Rig, client: &str) {
    deliver(
        r,
        Remote::Disconnected {
            client: client.into(),
        },
    );
}

fn type_line(r: &mut Rig, line: &str) -> Result<String, String> {
    let out = remote::keyboard(
        line,
        &mut r.app,
        &mut r.ui,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .expect("an /attach line is the keyboard's");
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

fn typed(code: &str) -> Vec<K> {
    code.chars().map(K::Char).collect()
}

fn attach_ask() -> Ask {
    Ask::Attach {
        claim: None,
        label: None,
        lineage: vec![],
        pid: Some(4123),
        cwd: Some("~/work/app".into()),
        requires: vec![],
        model: None,
        capacity: None,
    }
}

fn present_ask(title: &str) -> Ask {
    Ask::Present {
        claim: None,
        flow: None,
        title: title.into(),
        message: "three steps".into(),
        columns: vec![],
        rows: vec![],
    }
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

fn screen_code(r: &Rig) -> String {
    let log = log_text(r);
    let at = log.rfind("code ").expect("a code on screen") + 5;
    log[at..at + 4].to_owned()
}

/// Asks to attach, accepts it in the pop-up with its code and Enter, and returns the token the
/// client is handed on its next attach call.
fn accepted(r: &mut Rig, client: &str) -> String {
    connect_as(r, client);
    call_as(r, client, attach_ask()).unwrap();
    let code = screen_code(r);
    let mut script = typed(&code);
    script.push(K::Enter);
    keys(r, &script);
    let again = call_as(r, client, attach_ask()).unwrap();
    assert_eq!(again["status"], "attached", "{again}");
    again["client_token"]
        .as_str()
        .expect("a token is handed on accept")
        .to_owned()
}

#[test]
fn j474_the_three_flags_change_at_runtime_and_the_change_is_logged() {
    let mut r = rig(false, false);
    connect_as(&mut r, "editor");
    assert!(call(&mut r, attach_ask())
        .unwrap_err()
        .contains("--control-attach"));
    assert!(call(&mut r, present_ask("t"))
        .unwrap_err()
        .contains("--control-present"));
    let perm = Ask::Permission {
        id: "1".into(),
        decision: "allow".into(),
    };
    assert!(call(&mut r, perm.clone())
        .unwrap_err()
        .contains("--control-permission"));

    for flag in ["attach", "present", "permission"] {
        type_line(&mut r, &format!("/attach control {flag} on")).unwrap();
        assert!(
            log_text(&r).contains(&format!("control {flag} on")),
            "{flag}: {}",
            log_text(&r)
        );
    }
    assert_eq!(call(&mut r, attach_ask()).unwrap()["status"], "pending");
    r.ui.attach.deny();
    assert_eq!(call(&mut r, present_ask("t")).unwrap()["status"], "pending");
    let why = call(&mut r, perm.clone()).unwrap_err();
    assert!(!why.contains("--control-permission"), "{why}");

    type_line(&mut r, "/attach control permission off").unwrap();
    assert!(call(&mut r, perm)
        .unwrap_err()
        .contains("--control-permission"));
    assert!(log_text(&r).contains("control permission off"));
    type_line(&mut r, "/attach control present off").unwrap();
    assert!(call(&mut r, present_ask("t"))
        .unwrap_err()
        .contains("--control-present"));
    assert!(type_line(&mut r, "/attach control bogus on").is_err());
    assert!(type_line(&mut r, "/attach control attach maybe").is_err());
}

#[test]
fn j474_a_connect_request_opens_a_popup_and_enter_accepts() {
    let mut r = rig(true, false);
    connect_as(&mut r, "editor");
    call(&mut r, attach_ask()).unwrap();
    let screen = r.text();
    assert!(
        screen.contains("Enter accepts") && screen.contains("Esc refuses"),
        "{screen}"
    );
    assert!(
        screen.contains("editor") && screen.contains("attach"),
        "{screen}"
    );
    let mut script = typed(&screen_code(&r));
    script.push(K::Enter);
    keys(&mut r, &script);
    assert!(
        r.ui.attach.attached().is_some(),
        "Enter with the code accepts"
    );
    assert!(!r.text().contains("Enter accepts"), "the pop-up closes");
}

#[test]
fn j474_a_wrong_code_does_not_accept_and_esc_refuses() {
    let mut r = rig(true, false);
    connect_as(&mut r, "editor");
    call(&mut r, attach_ask()).unwrap();
    let mut wrong = typed("ZZZZ");
    wrong.push(K::Enter);
    keys(&mut r, &wrong);
    assert!(r.ui.attach.attached().is_none());
    assert!(
        r.text().contains("Enter accepts"),
        "still open after a wrong code"
    );
    keys(&mut r, &[K::Esc]);
    assert!(r.ui.attach.attached().is_none());
    assert!(!r.text().contains("Enter accepts"), "Esc closes it");
    assert!(type_line(&mut r, "/attach accept AAAA")
        .unwrap_err()
        .contains("nothing is waiting"));
}

#[test]
fn j474_a_panel_request_pops_up_over_a_prompt_with_text_and_leaves_the_text() {
    for finish in [K::Enter, K::Esc] {
        let mut r = rig(false, true);
        connect_as(&mut r, "editor");
        r.type_text("half a prompt");
        let out =
            call(&mut r, present_ask("the plan")).expect("a first panel is not refused as busy");
        assert_eq!(out["status"], "pending");
        assert!(r.text().contains("Enter accepts"), "{}", r.text());
        let mut script = if finish == K::Enter {
            typed(&screen_code(&r))
        } else {
            vec![K::Char('x')]
        };
        script.push(finish);
        keys(&mut r, &script);
        assert_eq!(
            r.ui.prompt.text, "half a prompt",
            "the prompt line is as it was ({finish:?})"
        );
        assert!(!r.text().contains("Enter accepts"));
    }
}

#[test]
fn j474_typing_the_accept_by_hand_still_works_and_the_popup_can_be_turned_off() {
    let mut r = rig(true, true);
    type_line(&mut r, "/attach popup off").unwrap();
    connect_as(&mut r, "editor");
    call(&mut r, attach_ask()).unwrap();
    assert!(
        !r.text().contains("Enter accepts"),
        "no pop-up when it is off"
    );
    let code = screen_code(&r);
    type_line(&mut r, &format!("/attach accept {code}")).unwrap();
    assert!(r.ui.attach.attached().is_some());
    // With the pop-up off a first panel still waits for an empty prompt line.
    connect_as(&mut r, "viewer");
    r.type_text("half a prompt");
    let why = call_as(&mut r, "viewer", present_ask("t")).unwrap_err();
    assert!(why.contains("busy"), "{why}");
}

#[test]
fn j474_an_accepted_client_is_not_asked_again_across_reconnects() {
    let mut r = rig(true, true);
    let token = accepted(&mut r, "editor");
    let asked_once = log_text(&r).matches("wants to attach").count();
    for _ in 0..3 {
        disconnect_as(&mut r, "editor");
        assert!(r.ui.attach.attached().is_none(), "the connection ended");
        connect_as(&mut r, "editor");
        let out = call(
            &mut r,
            Ask::Resume {
                token: token.clone(),
            },
        )
        .unwrap();
        assert_eq!(out["status"], "resumed", "{out}");
        assert!(r.ui.attach.attached().is_some());
        assert!(call(&mut r, Ask::NextStep).is_ok());
        assert!(
            !r.text().contains("Enter accepts"),
            "no pop-up for a client that was accepted"
        );
    }
    assert_eq!(
        log_text(&r).matches("wants to attach").count(),
        asked_once,
        "never asked again"
    );

    // A panel accepted once shows at once on the next connection, with the same token.
    connect_as(&mut r, "viewer");
    call_as(&mut r, "viewer", present_ask("first")).unwrap();
    let mut script = typed(&screen_code(&r));
    script.push(K::Enter);
    keys(&mut r, &script);
    let shown = call_as(&mut r, "viewer", present_ask("second")).unwrap();
    assert_eq!(shown["status"], "shown");
    let vt = shown["client_token"].as_str().unwrap().to_owned();
    disconnect_as(&mut r, "viewer");
    connect_as(&mut r, "viewer");
    call_as(&mut r, "viewer", Ask::Resume { token: vt }).unwrap();
    assert_eq!(
        call_as(&mut r, "viewer", present_ask("third")).unwrap()["status"],
        "shown"
    );
}

#[test]
fn j474_a_second_process_that_reuses_an_accepted_name_is_asked() {
    let mut r = rig(true, false);
    let token = accepted(&mut r, "editor");
    disconnect_as(&mut r, "editor");

    // Same name, no token.
    connect_as(&mut r, "editor");
    assert_eq!(call(&mut r, attach_ask()).unwrap()["status"], "pending");
    assert!(r.text().contains("Enter accepts"), "it is asked");
    keys(&mut r, &[K::Esc]);
    assert!(call(&mut r, Ask::NextStep).is_err());
    disconnect_as(&mut r, "editor");

    // Same name, a token that is not the one it was handed.
    connect_as(&mut r, "editor");
    assert!(call(
        &mut r,
        Ask::Resume {
            token: "cl-not-the-one".into()
        }
    )
    .is_err());
    assert_eq!(call(&mut r, attach_ask()).unwrap()["status"], "pending");
    keys(&mut r, &[K::Esc]);
    disconnect_as(&mut r, "editor");

    // Another name with the token it was not handed.
    connect_as(&mut r, "probe");
    assert!(call_as(&mut r, "probe", Ask::Resume { token }).is_err());
    assert!(call_as(&mut r, "probe", Ask::NextStep).is_err());
}

#[test]
fn j474_a_restart_asks_again() {
    let mut r = rig(true, false);
    let token = accepted(&mut r, "editor");
    r.ui.attach = Attachments::new(true, false);
    connect_as(&mut r, "editor");
    assert!(
        call(&mut r, Ask::Resume { token }).is_err(),
        "grants live in the process only"
    );
    assert_eq!(call(&mut r, attach_ask()).unwrap()["status"], "pending");
}

#[test]
fn j474_list_shows_accepted_clients_and_revoke_ends_the_connection_at_once() {
    let mut r = rig(true, true);
    let (tx, mut kicked) = tokio::sync::broadcast::channel::<String>(8);
    r.ui.attach.set_kick(tx);
    let token = accepted(&mut r, "editor");
    let list = type_line(&mut r, "/attach list").unwrap();
    assert!(list.contains("editor") && list.contains("attach"), "{list}");
    assert!(!list.contains(&token), "the token is never listed: {list}");

    let said = type_line(&mut r, "/attach revoke editor").unwrap();
    assert!(said.contains("editor"), "{said}");
    assert_eq!(
        kicked.try_recv().unwrap(),
        "editor",
        "the socket is told to close it"
    );
    assert!(
        r.ui.attach.attached().is_none(),
        "the attachment ends at once"
    );
    assert!(
        call(&mut r, Ask::NextStep).is_err(),
        "its next call is refused"
    );
    assert!(log_text(&r).contains("revoked"), "{}", log_text(&r));
    assert!(!type_line(&mut r, "/attach list")
        .unwrap()
        .contains("editor"));

    // Its token is dead, and the client is asked like a stranger.
    disconnect_as(&mut r, "editor");
    connect_as(&mut r, "editor");
    assert!(call(&mut r, Ask::Resume { token }).is_err());
    assert_eq!(call(&mut r, attach_ask()).unwrap()["status"], "pending");
    assert!(type_line(&mut r, "/attach revoke").is_err());
}

#[test]
fn j474_a_stale_controller_with_no_grant_is_released_by_revoke() {
    let mut r = rig(false, false);
    let (tx, mut kicked) = tokio::sync::broadcast::channel::<String>(8);
    r.ui.attach.set_kick(tx);
    connect_as(&mut r, "probe");
    let list = type_line(&mut r, "/attach list").unwrap();
    assert!(list.contains("probe"), "the controller is listed: {list}");
    type_line(&mut r, "/attach revoke probe").unwrap();
    assert_eq!(kicked.try_recv().unwrap(), "probe");
}
