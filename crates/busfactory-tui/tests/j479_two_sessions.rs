//! #479 (J8): several clients stay connected to the control socket at once. The screen shows the
//! one that controls (the slot is still one at a time, #274), and a client that leaves takes only
//! its own attachment with it.

use std::time::Instant;

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent};
use serde_json::Value as Json;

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

/// The keyboard types the code on screen into the pop-up and presses Enter, then the client asks again.
fn accept_at_the_keyboard(r: &mut Rig, client: &str) {
    let log: String = r
        .app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| {
            busfactory_core::state::value::get(row, "text")
                .and_then(busfactory_core::state::value::as_str)
                .map(str::to_owned)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let at = log.rfind("code ").expect("a code on screen") + 5;
    let mut script: Vec<K> = log[at..at + 4].chars().map(K::Char).collect();
    script.push(K::Enter);
    keys(r, &script);
    let again = call_as(r, client, attach_ask()).unwrap();
    assert_eq!(again["status"], "attached", "{again}");
}

#[test]
fn j479_the_status_answer_says_how_many_sessions_are_attached() {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, false);
    assert_eq!(
        call_as(&mut r, "claude-a", Ask::Status).unwrap()["attached_sessions"],
        0
    );
    for client in ["claude-a", "claude-b"] {
        deliver(
            &mut r,
            Remote::Connected {
                client: client.into(),
            },
        );
        call_as(&mut r, client, attach_ask()).unwrap();
        accept_at_the_keyboard(&mut r, client);
    }
    let status = call_as(&mut r, "claude-a", Ask::Status).unwrap();
    assert_eq!(status["attached_sessions"], 2, "{status}");
    assert_eq!(
        status["attached_capacity"], 2,
        "two sessions of capacity 1: {status}"
    );
    deliver(
        &mut r,
        Remote::Disconnected {
            client: "claude-a".into(),
        },
    );
    assert_eq!(
        call_as(&mut r, "claude-b", Ask::Status).unwrap()["attached_sessions"],
        1
    );
}

#[test]
fn j479_one_client_leaving_keeps_the_other_attached_and_the_controller_shown() {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, false);
    for client in ["claude-a", "claude-b"] {
        deliver(
            &mut r,
            Remote::Connected {
                client: client.into(),
            },
        );
        call_as(&mut r, client, attach_ask()).unwrap();
        accept_at_the_keyboard(&mut r, client);
    }
    // Being connected is not controlling: nobody is shown until a call takes the slot.
    assert_eq!(
        r.ui.remote, None,
        "a connection alone is not the controller"
    );
    deliver(
        &mut r,
        Remote::Controls {
            client: "claude-b".into(),
        },
    );
    assert_eq!(r.ui.remote.as_deref(), Some("claude-b"));
    let list = type_line(&mut r, "/attach list").unwrap();
    assert!(list.contains("controller: claude-b"), "{list}");
    assert!(list.contains("connected: claude-a, claude-b"), "{list}");
    assert_eq!(
        r.ui.attach.status()["sessions"].as_array().unwrap().len(),
        2
    );

    // The first one leaves: the other is still attached and still shown as the controller.
    deliver(
        &mut r,
        Remote::Disconnected {
            client: "claude-a".into(),
        },
    );
    let sessions = r.ui.attach.status()["sessions"].clone();
    assert_eq!(sessions.as_array().unwrap().len(), 1, "{sessions}");
    assert_eq!(sessions[0]["client"], "claude-b");
    assert_eq!(
        r.ui.remote.as_deref(),
        Some("claude-b"),
        "the controller is still shown"
    );
    assert!(r.text().contains("claude-b"), "{}", r.text());
    let list = type_line(&mut r, "/attach list").unwrap();
    assert!(
        list.contains("connected: claude-b") && !list.contains("connected: claude-a"),
        "{list}"
    );

    // The controller leaves: nobody is shown, and the session is not attached to anything.
    deliver(
        &mut r,
        Remote::Disconnected {
            client: "claude-b".into(),
        },
    );
    assert_eq!(r.ui.remote, None);
    assert!(r.ui.attach.attached().is_none());
}
