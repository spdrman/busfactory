//! #477 (J7): `/tool` at the keyboard and the `tool` request a client sends. The keyboard's command
//! changes the registry of the process and says so in the log; a client's request adds a tool that
//! asks until `/tool allow`, shows in the log tagged with the client, and cannot allow anything.

mod common;

use busfactory_core::live_tools::LiveTools;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_core::Msg;
use busfactory_tui::commands::{self, Env};
use busfactory_tui::prompt::Sent;
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::{json, Value as Json};

fn rig() -> Rig {
    Rig::new(session(), (120, 40), Theme::recording())
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    rx.try_recv().expect("every call is answered at once")
}

fn logged(r: &Rig, needle: &str) -> bool {
    r.app.store.log_rows(500).iter().any(|row| {
        get(row, "text")
            .and_then(as_str)
            .is_some_and(|t| t.contains(needle))
    })
}

fn keyboard(line: &str) -> Result<Vec<Msg>, String> {
    let env = Env {
        drivers: &[],
        routes: &[],
        lead: None,
        focused: None,
        runs: &[],
        states: &[],
        accounts: true,
        mcp: true,
        account_names: &[],
        attached_routes: &[],
        without_lead: &[],
    };
    match commands::send(line, &env) {
        Sent::Msgs(m) => Ok(m),
        Sent::Bad(why) => Err(why),
        Sent::Login(..) => unreachable!(),
    }
}

#[test]
fn j477_the_tool_command_changes_the_session_and_says_so() {
    let msgs = keyboard("/tool add j477kbd").unwrap();
    assert!(
        matches!(msgs.as_slice(), [Msg::Said { text }] if text.contains("bash(j477kbd *)")),
        "{msgs:?}"
    );
    let live = LiveTools::session();
    assert!(live
        .list()
        .iter()
        .any(|t| t.pattern.to_string() == "bash(j477kbd *)" && t.approved));
    assert!(keyboard("/tool list").is_ok());
    keyboard("/tool remove j477kbd").unwrap();
    assert!(live
        .list()
        .iter()
        .all(|t| t.pattern.to_string() != "bash(j477kbd *)"));
    assert!(keyboard("/tool add sudo").is_err());
}

#[test]
fn j477_a_client_adds_a_tool_that_asks_and_the_log_names_the_client() {
    let mut r = rig();
    let added = call(
        &mut r,
        Ask::Tool {
            request: json!({"action": "add", "pattern": "j477mcp"}),
        },
    )
    .unwrap();
    assert_eq!(added["tool"]["approved"], false);
    assert_eq!(added["tool"]["via"], "editor");
    assert!(
        logged(&r, "editor: tool add j477mcp"),
        "the log row names the client"
    );
    let rows = r.app.store.log_rows(500);
    assert!(rows
        .iter()
        .any(|row| get(row, "via").and_then(as_str) == Some("mcp")));
    let listed = call(
        &mut r,
        Ask::Tool {
            request: json!({"action": "list"}),
        },
    )
    .unwrap();
    assert!(listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["pattern"] == "bash(j477mcp *)"));
    // Allowing is the keyboard's: no request does it, and a client cannot type it either.
    assert!(call(
        &mut r,
        Ask::Tool {
            request: json!({"action": "allow", "pattern": "j477mcp"})
        }
    )
    .is_err());
    let line = remote::msgs(
        &Ask::Command {
            line: "/tool allow j477mcp".into(),
        },
        &busfactory_tui::input::Context::read(&r.app.graph),
        false,
        None,
    );
    assert!(line.unwrap_err().contains("keyboard"));
    assert!(LiveTools::session()
        .list()
        .iter()
        .any(|t| t.pattern.to_string() == "bash(j477mcp *)" && !t.approved));
    keyboard("/tool allow j477mcp").unwrap();
    assert!(LiveTools::session()
        .list()
        .iter()
        .any(|t| t.pattern.to_string() == "bash(j477mcp *)" && t.approved));
    let removed = call(
        &mut r,
        Ask::Tool {
            request: json!({"action": "remove", "pattern": "j477mcp"}),
        },
    )
    .unwrap();
    assert_eq!(removed["removed"], "bash(j477mcp *)");
}
