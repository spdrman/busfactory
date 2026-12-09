//! #476 (J6): every capability can be switched on and off while the server runs, from the keyboard
//! (`/mcp allow|deny|status|lock|unlock`) and by a client (`capability_list`, `capability_allow`, `capability_deny`). A change
//! takes effect on the next call, the client is told with `tools/list_changed`, a client's change is
//! shown on the screen, and `/mcp lock` freezes the set against clients.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::snapshot::SnapshotManifest;
use busfactory_devq_core::client::DevqClient;
use busfactory_mcp::{Caps, Devq, Server, SessionLink};
use rmcp::model::{CallToolResult, Implementation};
use rmcp::ErrorData;
use serde_json::{json, Value};

/// Every capability, in the order a person turns them on (gates needs write), and the tool it lists.
const CAPS: [(&str, Option<&str>); 13] = [
    ("write", Some("workflow_create")),
    ("gates", None),
    ("run", Some("workflow_run")),
    ("session-list", Some("session_list")),
    ("session-status", Some("session_status")),
    ("session-send", Some("session_send")),
    ("session-command", Some("session_command")),
    ("session-cancel", Some("session_cancel")),
    ("session-transcript", Some("session_transcript")),
    ("permission", Some("session_permission")),
    ("attach", Some("busfactory_attach")),
    ("present", Some("session_present")),
    ("devq-control", Some("devq_cancel")),
];

struct Fake;

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }
    fn call(&self, _client: &str, _request: Value) -> Result<Value, String> {
        Ok(json!({"accepted": true}))
    }
}

/// A server that starts with nothing allowed, with a session and a devq pool behind it.
fn rig() -> (Server, busfactory_testkit::Xdg) {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let pool = Arc::new(FakeClient::default());
    let staging = pool.clone();
    let server = server.with_session(Arc::new(Fake)).with_devq(Devq {
        client: pool,
        config: DevqConfig::default(),
        stage: Box::new(move |_root| {
            let pool = staging.clone();
            Box::pin(async move {
                pool.stage(&SnapshotManifest::new(Vec::new()), Path::new("unused")).await.map(|s| s.digest)
            })
        }),
    });
    (server, home)
}

fn names(server: &Server) -> Vec<String> {
    server.tools().iter().map(|t| t.name.to_string()).collect()
}

fn who(name: &str) -> Implementation {
    Implementation::new(name, "1.0.0")
}

fn call(server: &Server, tool: &str, args: Value) -> Result<CallToolResult, ErrorData> {
    server.call(Some(&who("claude-code")), tool, args.as_object().cloned(), Instant::now())
}

fn text(r: &CallToolResult) -> String {
    r.content[0].as_text().map(|t| t.text.clone()).unwrap_or_default()
}

#[test]
fn j476_the_capability_tools_are_listed_with_nothing_allowed() {
    let (server, _home) = rig();
    let listed = names(&server);
    for tool in ["capability_list", "capability_allow", "capability_deny"] {
        assert!(listed.iter().any(|n| n == tool), "{tool} in {listed:?}");
    }
    for t in server.tools().iter().filter(|t| t.name.starts_with("capability_")) {
        assert!(t.annotations.is_some() && t.output_schema.is_some(), "{}", t.name);
        assert_eq!(t.input_schema["additionalProperties"], false, "{}", t.name);
    }
}

#[test]
fn j476_the_keyboard_turns_every_capability_on_and_off() {
    let (server, _home) = rig();
    let control = server.control();
    for (cap, tool) in CAPS {
        assert!(!server.caps().on(cap), "{cap} starts off");
        let said = control.command(&format!("/mcp allow {cap}"));
        assert!(server.caps().on(cap), "{cap} on after /mcp allow: {said}");
        if let Some(tool) = tool {
            assert!(names(&server).iter().any(|n| n == tool), "{tool} listed once {cap} is on");
        }
    }
    for (cap, tool) in CAPS.iter().rev() {
        let said = control.command(&format!("/mcp deny {cap}"));
        assert!(!server.caps().on(cap), "{cap} off after /mcp deny: {said}");
        if let Some(tool) = tool {
            assert!(!names(&server).iter().any(|n| n == tool), "{tool} gone once {cap} is off");
        }
    }
}

/// The keyboard alone holds these: a client cannot switch them on, for itself or anyone.
const KEYBOARD_ONLY: [&str; 4] = ["permission", "attach", "present", "devq-control"];

fn client_caps() -> impl Iterator<Item = (&'static str, Option<&'static str>)> {
    CAPS.into_iter().filter(|(cap, _)| !KEYBOARD_ONLY.contains(cap))
}

fn names_for(server: &Server, client: &str) -> Vec<String> {
    server.tools_for(client).iter().map(|t| t.name.to_string()).collect()
}

#[test]
fn j476_a_client_turns_run_write_gates_and_the_session_tools_on_and_off_for_itself() {
    let (server, _home) = rig();
    for (cap, tool) in client_caps() {
        let r = call(&server, "capability_allow", json!({"capability": cap})).unwrap();
        assert_ne!(r.is_error, Some(true), "allow {cap}: {}", text(&r));
        assert!(server.caps_for("claude-code").on(cap), "{cap} on for the caller");
        assert!(!server.caps().on(cap), "{cap} is not on for the process");
        if let Some(tool) = tool {
            assert!(names_for(&server, "claude-code").iter().any(|n| n == tool), "{tool} is in the caller's tools/list without reconnecting");
            assert!(!names_for(&server, "someone-else").iter().any(|n| n == tool), "{tool} stays out of another client's list");
            assert!(!names(&server).iter().any(|n| n == tool));
        }
    }
    let listed = call(&server, "capability_list", json!({})).unwrap().structured_content.unwrap();
    for (cap, _) in CAPS {
        let row = listed["capabilities"].as_array().unwrap().iter().find(|r| r["name"] == cap).unwrap_or_else(|| panic!("{cap} in {listed}"));
        assert_eq!(row["on"], !KEYBOARD_ONLY.contains(&cap), "{cap}");
    }
    for (cap, tool) in client_caps().collect::<Vec<_>>().into_iter().rev() {
        let r = call(&server, "capability_deny", json!({"capability": cap})).unwrap();
        assert_ne!(r.is_error, Some(true), "deny {cap}: {}", text(&r));
        assert!(!server.caps_for("claude-code").on(cap), "{cap} off");
        if let Some(tool) = tool {
            assert!(!names_for(&server, "claude-code").iter().any(|n| n == tool), "{tool} gone");
        }
    }
}

#[test]
fn j476_a_client_cannot_switch_on_what_only_the_keyboard_holds() {
    let (server, _home) = rig();
    for cap in KEYBOARD_ONLY {
        let r = call(&server, "capability_allow", json!({"capability": cap})).unwrap();
        assert_eq!(r.is_error, Some(true), "{cap}");
        assert!(text(&r).contains("keyboard") && text(&r).contains(&format!("/mcp allow {cap}")), "{}", text(&r));
        assert!(!server.caps_for("claude-code").on(cap) && !server.caps().on(cap), "{cap}");
    }
    // A capability the keyboard turned on stays the keyboard's: a client cannot turn it off either.
    server.control().command("/mcp allow permission");
    let r = call(&server, "capability_deny", json!({"capability": "permission"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(server.caps().on("permission"));
    // Lock, unlock and the saved default are not tools at all.
    for t in names(&server) {
        assert!(!t.contains("lock") && !t.contains("save") && !t.contains("default"), "{t}");
    }
    for tool in ["capability_lock", "capability_unlock", "capability_save"] {
        assert!(call(&server, tool, json!({})).is_err(), "{tool}");
    }
}

#[test]
fn j476_a_grant_is_the_clients_own_and_the_keyboard_can_take_it_back() {
    let (server, _home) = rig();
    let other = who("script");
    call(&server, "capability_allow", json!({"capability": "run"})).unwrap();
    let theirs = server.call(Some(&other), "capability_list", None, Instant::now()).unwrap().structured_content.unwrap();
    let run = theirs["capabilities"].as_array().unwrap().iter().find(|r| r["name"] == "run").unwrap().clone();
    assert_eq!(run["on"], false, "another client does not have it");
    server.control().command("/mcp deny run");
    assert!(!server.caps_for("claude-code").on("run"), "a keyboard deny takes every grant back");
    // A new process starts with no grants: they live in memory only.
    let (fresh, _h) = rig();
    assert!(!fresh.caps_for("claude-code").on("run"));
}

#[test]
fn j476_status_matches_what_tools_list_returns() {
    let (server, _home) = rig();
    let control = server.control();
    for line in ["/mcp allow write", "/mcp allow run", "/mcp allow session-status", "/mcp allow devq-control"] {
        control.command(line);
    }
    let status = control.command("/mcp status");
    for (cap, _) in CAPS {
        assert!(status.contains(cap), "{cap} in {status}");
    }
    for tool in names(&server) {
        assert!(status.contains(&tool), "{tool} is listed, so status says so: {status}");
    }
    assert!(!status.contains("session_send"), "{status}");
    let listed = call(&server, "capability_list", json!({})).unwrap().structured_content.unwrap();
    let mut from_list: Vec<String> = listed["tools"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_owned()).collect();
    let mut real = names_for(&server, "claude-code");
    from_list.sort();
    real.sort();
    assert_eq!(from_list, real);
}

#[test]
fn j476_a_tool_that_is_off_is_refused_with_the_command_that_enables_it() {
    let (server, _home) = rig();
    for (cap, tool) in CAPS {
        let Some(tool) = tool else { continue };
        let refused = match call(&server, tool, json!({})) {
            Err(e) => e.message.to_string(),
            Ok(r) => text(&r),
        };
        assert!(refused.contains(&format!("/mcp allow {cap}")), "{tool}: {refused}");
    }
}

#[test]
fn j476_lock_makes_capability_allow_and_deny_refuse() {
    let (server, _home) = rig();
    let control = server.control();
    control.command("/mcp allow run");
    control.command("/mcp lock");
    let before = server.caps();
    for tool in ["capability_allow", "capability_deny"] {
        let r = call(&server, tool, json!({"capability": "run"})).unwrap();
        assert_eq!(r.is_error, Some(true), "{tool}");
        assert!(text(&r).contains("locked"), "{}", text(&r));
    }
    let r = call(&server, "capability_allow", json!({"capability": "write"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(server.caps(), before, "nothing moved while locked");
    assert_ne!(call(&server, "capability_list", json!({})).unwrap().is_error, Some(true), "reading still works");
    assert!(control.command("/mcp status").contains("locked"));
    control.command("/mcp unlock");
    let r = call(&server, "capability_allow", json!({"capability": "write"})).unwrap();
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(server.caps_for("claude-code").on("write"));
    // What the keyboard turned on is the keyboard's to turn off, locked or not.
    let r = call(&server, "capability_deny", json!({"capability": "run"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(server.caps().on("run"));
}

#[test]
fn j476_a_clients_change_is_shown_with_its_name_and_tagged_mcp() {
    let (server, home) = rig();
    let control = server.control();
    call(&server, "capability_allow", json!({"capability": "run"})).unwrap();
    let shown = control.take_notices();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].contains("mcp") && shown[0].contains("claude-code") && shown[0].contains("run"), "{shown:?}");
    assert!(control.take_notices().is_empty(), "taken once");
    control.command("/mcp deny run");
    let shown = control.take_notices();
    assert!(shown[0].contains("keyboard") && shown[0].contains("run") && !shown[0].contains("mcp:"), "{shown:?}");
    let lines = common::audit_lines(&home);
    assert!(lines.iter().any(|l| l["tool"] == "capability_allow" && l["client"]["name"] == "claude-code"));
}

#[test]
fn j476_devq_control_without_a_pool_says_what_is_missing() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let said = server.control().command("/mcp allow devq-control");
    assert!(said.contains("--devq") && said.contains("token_file"), "{said}");
    assert!(!server.caps().on("devq-control"));
    let r = call(&server, "capability_allow", json!({"capability": "devq-control"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("keyboard"), "{}", text(&r));
}

#[test]
fn j476_gates_needs_write_and_denying_write_takes_gates_with_it() {
    let (server, _home) = rig();
    let control = server.control();
    let said = control.command("/mcp allow gates");
    assert!(said.contains("write") && !server.caps().on("gates"), "{said}");
    control.command("/mcp allow write");
    control.command("/mcp allow gates");
    assert!(server.caps().on("gates"));
    control.command("/mcp deny write");
    assert!(!server.caps().on("gates"), "gates cannot outlive write");
}

#[test]
fn j476_an_unknown_capability_and_a_bad_command_are_said_not_ignored() {
    let (server, _home) = rig();
    let control = server.control();
    let said = control.command("/mcp allow teleport");
    assert!(said.contains("teleport") && said.contains("session-list"), "{said}");
    let r = call(&server, "capability_allow", json!({"capability": "teleport"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(control.command("/mcp").contains("allow"), "usage");
    assert_eq!(server.caps(), Caps::default());
}

/// The wire: a client that listed the tools is told with `notifications/tools/list_changed`
/// when a client or the keyboard changes the set.
#[test]
fn j476_the_client_is_told_tools_changed_without_reconnecting() {
    use rmcp::ServiceExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (server, _home) = rig();
    let control = server.control();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
        let (client, host) = tokio::io::duplex(1 << 16);
        let mut cw = client;
        let (host_r, host_w) = tokio::io::split(host);
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"claude-code","version":"1"}}});
        cw.write_all(format!("{init}\n").as_bytes()).await.unwrap();
        let running = server.serve((host_r, host_w)).await.expect("handshake");
        let (reader, mut writer) = tokio::io::split(cw);
        let mut lines = BufReader::new(reader).lines();
        let hello: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(hello["result"]["capabilities"]["tools"]["listChanged"] == true, "{hello}");
        for m in [
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"capability_allow","arguments":{"capability":"run"}}}),
        ] {
            writer.write_all(format!("{m}\n").as_bytes()).await.unwrap();
        }
        let mut seen = 0;
        let mut told = false;
        while !told {
            let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line()).await.expect("a line in time").unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            told = v["method"] == "notifications/tools/list_changed";
            seen += 1;
            assert!(seen < 10);
        }
        // The keyboard too.
        control.command("/mcp allow write");
        control.notify_changed().await;
        loop {
            let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line()).await.expect("a second notification").unwrap().unwrap();
            if serde_json::from_str::<Value>(&line).unwrap()["method"] == "notifications/tools/list_changed" {
                break;
            }
        }
        drop(running);
    });
}

/// A link whose session is gone: there is no live session to ask.
struct Gone;

impl SessionLink for Gone {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Err("no live busfactory session to connect to: start busfactory in a terminal first".into())
    }
    fn call(&self, _client: &str, _request: Value) -> Result<Value, String> {
        Err("no live busfactory session to connect to".into())
    }
}

/// A session whose keyboard has accepted nobody: it answers, and says the client is a stranger.
struct Strangers;

impl SessionLink for Strangers {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        match request["op"].as_str() {
            Some("capabilities") => Ok(json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []})),
            _ => Err("this client is not accepted: ask the user to accept it at the busfactory keyboard".into()),
        }
    }
}

fn refusal(r: Result<CallToolResult, ErrorData>) -> ErrorData {
    r.expect_err("a call to a tool that is not listed is a protocol error")
}

#[test]
fn j476_a_server_with_no_live_session_does_not_list_or_answer_capability_allow() {
    let (plain, _home) = common::server(Caps::default(), Redactor::new());
    let (gone, _home2) = common::server(Caps::default(), Redactor::new());
    for (what, server) in [("no link at all", plain), ("a link with no live session", gone.with_session(Arc::new(Gone)))] {
        let listed = names(&server);
        assert!(listed.iter().any(|n| n == "capability_list"), "{what}: capability_list stays: {listed:?}");
        for tool in ["capability_allow", "capability_deny"] {
            assert!(!listed.iter().any(|n| n == tool), "{what}: {tool} is not listed: {listed:?}");
            let e = refusal(call(&server, tool, json!({"capability": "run"})));
            assert_eq!(e.code.0, -32602, "{what}: {tool}");
        }
        assert!(!server.caps_for("claude-code").on("run"), "{what}");
        let r = call(&server, "capability_list", json!({})).unwrap();
        assert_ne!(r.is_error, Some(true), "{what}: {}", text(&r));
    }
}

#[test]
fn j476_a_client_that_was_not_accepted_is_refused() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let server = server.with_session(Arc::new(Strangers));
    let listed = names(&server);
    assert!(listed.iter().any(|n| n == "capability_list"), "{listed:?}");
    for tool in ["capability_allow", "capability_deny"] {
        assert!(!listed.iter().any(|n| n == tool), "{tool} is not listed for a client the keyboard has not accepted: {listed:?}");
        let e = refusal(call(&server, tool, json!({"capability": "run"})));
        assert_eq!(e.code.0, -32602, "{tool}");
        assert!(e.message.contains("accept"), "the refusal says how to get accepted: {}", e.message);
    }
    assert!(!server.caps_for("claude-code").on("run"));
    let listed = call(&server, "capability_list", json!({})).unwrap().structured_content.unwrap();
    assert_eq!(listed["accepted"], false, "{listed}");
}
