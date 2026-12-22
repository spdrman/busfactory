//! #498: the log a client reads through `session_transcript` (and `/log`) hides the acceptance code and
//! nothing else. The words after a client name stay whole: "claude-code connected", not
//! "claude-code ****ected".

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::Value as Json;

const CLIENT: &str = "claude-code";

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

/// The rows' text exactly as the client gets them from the `/log` command.
fn client_log(r: &mut Rig) -> Vec<String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    deliver(
        r,
        Remote::Call {
            client: "editor".into(),
            ask: Ask::Command {
                line: "/log".into(),
            },
            reply: tx,
        },
    );
    let out: Json = rx
        .try_recv()
        .expect("answered at once")
        .expect("log answers");
    out["log"]
        .as_array()
        .expect("log rows")
        .iter()
        .flat_map(strings)
        .collect()
}

/// Every string inside a row, whatever shape the row is serialised in.
fn strings(v: &Json) -> Vec<String> {
    match v {
        Json::String(s) => vec![s.clone()],
        Json::Array(a) => a.iter().flat_map(strings).collect(),
        Json::Object(o) => o.values().flat_map(strings).collect(),
        _ => vec![],
    }
}

#[test]
fn j498_a_connect_row_keeps_its_word() {
    let mut r = rig();
    deliver(
        &mut r,
        Remote::Connected {
            client: CLIENT.into(),
        },
    );
    let log = client_log(&mut r);
    assert!(
        log.iter().any(|t| t.contains("claude-code connected")),
        "{log:?}"
    );
}

#[test]
fn j498_a_disconnect_row_keeps_its_word() {
    let mut r = rig();
    deliver(
        &mut r,
        Remote::Connected {
            client: CLIENT.into(),
        },
    );
    deliver(
        &mut r,
        Remote::Disconnected {
            client: CLIENT.into(),
        },
    );
    let log = client_log(&mut r);
    assert!(
        log.iter().any(|t| t.contains("claude-code disconnected")),
        "{log:?}"
    );
}

#[test]
fn j498_a_panel_request_masks_only_the_code() {
    let mut r = rig();
    deliver(
        &mut r,
        Remote::Connected {
            client: CLIENT.into(),
        },
    );
    let (tx, _rx) = tokio::sync::oneshot::channel();
    deliver(
        &mut r,
        Remote::Call {
            client: CLIENT.into(),
            ask: Ask::Present {
                claim: None,
                flow: None,
                title: "t".into(),
                message: "three steps".into(),
                columns: vec![],
                rows: vec![],
            },
            reply: tx,
        },
    );
    let log = client_log(&mut r);
    let row = log
        .iter()
        .find(|t| t.contains("show a panel"))
        .unwrap_or_else(|| panic!("a panel row: {log:?}"));
    assert!(
        row.contains(
            "claude-code wants to show a panel, code ****: type /attach accept **** to allow"
        ),
        "{row}"
    );
}

#[test]
fn j498_a_word_that_merely_ends_in_code_is_not_a_code_prefix() {
    let mut r = rig();
    deliver(
        &mut r,
        Remote::Connected {
            client: "my-code".into(),
        },
    );
    deliver(
        &mut r,
        Remote::Connected {
            client: "decode".into(),
        },
    );
    let log = client_log(&mut r);
    assert!(
        log.iter().any(|t| t.contains("my-code connected")),
        "{log:?}"
    );
    assert!(
        log.iter().any(|t| t.contains("decode connected")),
        "{log:?}"
    );
}
