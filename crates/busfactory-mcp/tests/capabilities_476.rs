//! #476 (J6): every capability can be switched on and off while the server runs, from the keyboard
//! (`/mcp allow|deny|status|lock|unlock`, which the terminal session holds: `busfactory_core::mcp_caps::Policy`)
//! and by a client (`capability_list`, `capability_allow`, `capability_deny`). `busfactory mcp` is a
//! cache of the session: the stand-in below answers over the link the way the session does. A change
//! takes effect on the next call, the client is told with `tools/list_changed`, and `/mcp lock`
//! freezes the set against clients. The keyboard's own commands and the toast are tested in
//! `busfactory-tui/tests/j476_mcp_command.rs`; the real socket in `busfactory/tests/j476_mcp_socket.rs`.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex, Once};
use std::time::Instant;

use busfactory_core::mcp_caps::Policy;
use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_mcp::{Caps, Depot, Server, SessionLink};
use rmcp::model::{CallToolResult, Implementation};
use rmcp::ErrorData;
use serde_json::{json, Value};

/// Every capability, in the order a person turns them on (gates needs write), and the tool it lists.
const CAPS: [(&str, Option<&str>); 14] = [
    ("write", Some("route_create")),
    ("gates", None),
    ("run", Some("route_run")),
    ("session-list", Some("session_list")),
    ("session-status", Some("session_status")),
    ("session-send", Some("session_send")),
    ("session-command", Some("session_command")),
    ("session-cancel", Some("session_cancel")),
    ("session-transcript", Some("session_transcript")),
    ("permission", Some("session_permission")),
    ("attach", Some("busfactory_attach")),
    ("present", Some("session_present")),
    ("attach-run", Some("attached_route_run")),
    ("depot-control", Some("depot_cancel")),
];

/// The token the stand-in session gave every client it accepts.
const TOKEN: &str = "tok-j476";

/// The terminal session as this process sees it: the keyboard's policy behind the socket. A client
/// that shows the token is accepted.
struct Tui {
    policy: Mutex<Policy>,
    asked: Mutex<Vec<(String, Value)>>,
}

impl Tui {
    /// `/mcp allow|deny <cap>` typed at the keyboard.
    fn keyboard(&self, allow: bool, cap: &str) -> Result<String, String> {
        self.policy.lock().unwrap().keyboard(allow, cap, None)
    }

    fn lock(&self, on: bool) {
        self.policy.lock().unwrap().lock(on);
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    })
}

impl SessionLink for Tui {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }
    fn call(&self, client: &str, request: Value) -> Result<Value, String> {
        self.asked
            .lock()
            .unwrap()
            .push((client.to_owned(), request.clone()));
        let accepted = request["client_token"].as_str() == Some(TOKEN);
        let mut policy = self.policy.lock().unwrap();
        match request["op"].as_str() {
            Some("capabilities") => {
                policy.report(
                    &strings(&request["base"]),
                    &strings(&request["tools"]),
                    request["depot"] == true,
                );
                Ok(policy.view(client, accepted))
            }
            Some("capability") if accepted => policy.change(
                client,
                request["capability"].as_str().unwrap_or(""),
                request["on"] == true,
            ),
            Some("capability") => Err(
                "this client is not accepted: ask the user to accept it at the busfactory keyboard"
                    .into(),
            ),
            _ => Ok(json!({"accepted": true})),
        }
    }
}

/// Every test's clients show the same token, from the file the client side reads.
fn token_file() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let file = std::env::temp_dir().join(format!("j476-client-token-{}", std::process::id()));
        std::fs::write(&file, TOKEN).unwrap();
        std::env::set_var("BUSFACTORY_CLIENT_TOKEN_FILE", file);
    });
}

/// A server that starts with nothing allowed, with a session that accepts its clients and a depot fleet behind it.
fn rig() -> (Server, Arc<Tui>, busfactory_testkit::Xdg) {
    token_file();
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let tui = Arc::new(Tui {
        policy: Mutex::default(),
        asked: Mutex::default(),
    });
    let server = server.with_session(tui.clone()).with_depot(Depot {
        client: fleet,
        config: DepotConfig::default(),
        stage: Box::new(move |_root| {
            let pool = staging.clone();
            Box::pin(async move {
                pool.stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    (server, tui, home)
}

fn names(server: &Server) -> Vec<String> {
    server.tools().iter().map(|t| t.name.to_string()).collect()
}

fn who(name: &str) -> Implementation {
    Implementation::new(name, "1.0.0")
}

fn call(server: &Server, tool: &str, args: Value) -> Result<CallToolResult, ErrorData> {
    server.call(
        Some(&who("claude-code")),
        tool,
        args.as_object().cloned(),
        Instant::now(),
    )
}

fn text(r: &CallToolResult) -> String {
    r.content[0]
        .as_text()
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

/// What the process itself allows now, after it has asked the session.
fn global(server: &Server) -> Caps {
    server.tools_for("claude-code");
    server.caps()
}

#[test]
fn j476_the_capability_tools_are_listed_with_nothing_allowed() {
    let (server, _tui, _home) = rig();
    let listed = names(&server);
    for tool in ["capability_list", "capability_allow", "capability_deny"] {
        assert!(listed.iter().any(|n| n == tool), "{tool} in {listed:?}");
    }
    for t in server
        .tools()
        .iter()
        .filter(|t| t.name.starts_with("capability_"))
    {
        assert!(
            t.annotations.is_some() && t.output_schema.is_some(),
            "{}",
            t.name
        );
        assert_eq!(t.input_schema["additionalProperties"], false, "{}", t.name);
        let out = t.output_schema.as_ref().unwrap();
        assert_eq!(
            out["additionalProperties"], false,
            "{}: the output schema is closed",
            t.name
        );
        assert!(
            out["properties"].as_object().is_some_and(|p| !p.is_empty()),
            "{}: the output schema says what it returns",
            t.name
        );
    }
}

#[test]
fn j476_the_keyboard_turns_every_capability_on_and_off() {
    let (server, tui, _home) = rig();
    for (cap, tool) in CAPS {
        assert!(!global(&server).on(cap), "{cap} starts off");
        let said = tui.keyboard(true, cap).unwrap();
        assert!(global(&server).on(cap), "{cap} on after /mcp allow: {said}");
        if let Some(tool) = tool {
            assert!(
                names(&server).iter().any(|n| n == tool),
                "{tool} listed once {cap} is on"
            );
        }
    }
    for (cap, tool) in CAPS.iter().rev() {
        let said = tui.keyboard(false, cap).unwrap();
        assert!(
            !global(&server).on(cap),
            "{cap} off after /mcp deny: {said}"
        );
        if let Some(tool) = tool {
            assert!(
                !names(&server).iter().any(|n| n == tool),
                "{tool} gone once {cap} is off"
            );
        }
    }
}

/// The keyboard alone holds these: a client cannot switch them on, for itself or anyone.
const KEYBOARD_ONLY: [&str; 5] = [
    "permission",
    "attach",
    "present",
    "attach-run",
    "depot-control",
];

fn client_caps() -> impl Iterator<Item = (&'static str, Option<&'static str>)> {
    CAPS.into_iter()
        .filter(|(cap, _)| !KEYBOARD_ONLY.contains(cap))
}

fn names_for(server: &Server, client: &str) -> Vec<String> {
    server
        .tools_for(client)
        .iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn j476_a_client_turns_run_write_gates_and_the_session_tools_on_and_off_for_itself() {
    let (server, _tui, _home) = rig();
    for (cap, tool) in client_caps() {
        let r = call(&server, "capability_allow", json!({"capability": cap})).unwrap();
        assert_ne!(r.is_error, Some(true), "allow {cap}: {}", text(&r));
        assert!(
            server.caps_for("claude-code").on(cap),
            "{cap} on for the caller"
        );
        assert!(!global(&server).on(cap), "{cap} is not on for the process");
        if let Some(tool) = tool {
            assert!(
                names_for(&server, "claude-code").iter().any(|n| n == tool),
                "{tool} is in the caller's tools/list without reconnecting"
            );
            assert!(
                !names_for(&server, "someone-else").iter().any(|n| n == tool),
                "{tool} stays out of another client's list"
            );
            assert!(!names(&server).iter().any(|n| n == tool));
        }
    }
    let listed = call(&server, "capability_list", json!({}))
        .unwrap()
        .structured_content
        .unwrap();
    for (cap, _) in CAPS {
        let row = listed["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == cap)
            .unwrap_or_else(|| panic!("{cap} in {listed}"));
        assert_eq!(row["on"], !KEYBOARD_ONLY.contains(&cap), "{cap}");
    }
    for (cap, tool) in client_caps().collect::<Vec<_>>().into_iter().rev() {
        let r = call(&server, "capability_deny", json!({"capability": cap})).unwrap();
        assert_ne!(r.is_error, Some(true), "deny {cap}: {}", text(&r));
        assert!(!server.caps_for("claude-code").on(cap), "{cap} off");
        if let Some(tool) = tool {
            assert!(
                !names_for(&server, "claude-code").iter().any(|n| n == tool),
                "{tool} gone"
            );
        }
    }
}

#[test]
fn j476_a_client_cannot_switch_on_what_only_the_keyboard_holds() {
    let (server, tui, _home) = rig();
    for cap in KEYBOARD_ONLY {
        let r = call(&server, "capability_allow", json!({"capability": cap})).unwrap();
        assert_eq!(r.is_error, Some(true), "{cap}");
        assert!(
            text(&r).contains("keyboard") && text(&r).contains(&format!("/mcp allow {cap}")),
            "{}",
            text(&r)
        );
        assert!(
            !server.caps_for("claude-code").on(cap) && !global(&server).on(cap),
            "{cap}"
        );
    }
    // A capability the keyboard turned on stays the keyboard's: a client cannot turn it off either.
    tui.keyboard(true, "permission").unwrap();
    let r = call(
        &server,
        "capability_deny",
        json!({"capability": "permission"}),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(global(&server).on("permission"));
    // Lock, unlock and the saved default are not tools at all.
    let listed = names(&server);
    for forbidden in [
        "capability_lock",
        "capability_unlock",
        "capability_save",
        "capability_default",
        "capability_save_default",
    ] {
        assert!(
            !listed.iter().any(|t| t == forbidden),
            "{forbidden} in {listed:?}"
        );
        assert!(call(&server, forbidden, json!({})).is_err(), "{forbidden}");
    }
}

#[test]
fn j476_a_grant_is_the_clients_own_and_the_keyboard_can_take_it_back() {
    let (server, tui, _home) = rig();
    let other = who("script");
    call(&server, "capability_allow", json!({"capability": "run"})).unwrap();
    let theirs = server
        .call(Some(&other), "capability_list", None, Instant::now())
        .unwrap()
        .structured_content
        .unwrap();
    let run = theirs["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "run")
        .unwrap()
        .clone();
    assert_eq!(run["on"], false, "another client does not have it");
    tui.keyboard(false, "run").unwrap();
    assert!(
        !server.caps_for("claude-code").on("run"),
        "a keyboard deny takes every grant back"
    );
    // A new process starts with no grants: they live in the session's memory only.
    let (fresh, _tui, _h) = rig();
    assert!(!fresh.caps_for("claude-code").on("run"));
}

#[test]
fn j476_what_the_server_reports_is_what_status_shows_and_what_tools_list_returns() {
    let (server, tui, _home) = rig();
    for cap in ["write", "run", "session-status", "depot-control"] {
        tui.keyboard(true, cap).unwrap();
    }
    let mut real = names_for(&server, "claude-code");
    let status = tui.policy.lock().unwrap().status();
    for (cap, _) in CAPS {
        assert!(status.contains(cap), "{cap} in {status}");
    }
    for tool in &real {
        assert!(
            status.contains(tool.as_str()),
            "{tool} is listed, so status says so: {status}"
        );
    }
    assert!(!status.contains("session_send"), "{status}");
    let listed = call(&server, "capability_list", json!({}))
        .unwrap()
        .structured_content
        .unwrap();
    let mut from_list: Vec<String> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect();
    from_list.sort();
    real.sort();
    assert_eq!(from_list, real);
}

#[test]
fn j476_a_tool_that_is_off_is_refused_with_the_command_that_enables_it() {
    let (server, _tui, _home) = rig();
    for (cap, tool) in CAPS {
        let Some(tool) = tool else { continue };
        let refused = match call(&server, tool, json!({})) {
            Err(e) => e.message.to_string(),
            Ok(r) => text(&r),
        };
        assert!(
            refused.contains(&format!("/mcp allow {cap}")),
            "{tool}: {refused}"
        );
    }
}

#[test]
fn j476_lock_makes_capability_allow_and_deny_refuse() {
    let (server, tui, _home) = rig();
    tui.keyboard(true, "run").unwrap();
    tui.lock(true);
    let before = global(&server);
    for tool in ["capability_allow", "capability_deny"] {
        let r = call(&server, tool, json!({"capability": "run"})).unwrap();
        assert_eq!(r.is_error, Some(true), "{tool}");
        assert!(text(&r).contains("locked"), "{}", text(&r));
    }
    let r = call(&server, "capability_allow", json!({"capability": "write"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(global(&server), before, "nothing moved while locked");
    let listed = call(&server, "capability_list", json!({})).unwrap();
    assert_ne!(listed.is_error, Some(true), "reading still works");
    assert_eq!(listed.structured_content.unwrap()["locked"], true);
    tui.lock(false);
    let r = call(&server, "capability_allow", json!({"capability": "write"})).unwrap();
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(server.caps_for("claude-code").on("write"));
    // What the keyboard turned on is the keyboard's to turn off, locked or not.
    let r = call(&server, "capability_deny", json!({"capability": "run"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(global(&server).on("run"));
}

#[test]
fn j476_a_clients_change_goes_to_the_session_with_its_name_and_token_and_is_audited() {
    let (server, tui, home) = rig();
    call(&server, "capability_allow", json!({"capability": "run"})).unwrap();
    let asked = tui.asked.lock().unwrap().clone();
    let (client, request) = asked
        .iter()
        .find(|(_, r)| r["op"] == "capability")
        .expect("the change reached the session");
    assert_eq!(client, "claude-code");
    assert_eq!(
        (
            request["capability"].as_str(),
            request["on"].as_bool(),
            request["client_token"].as_str()
        ),
        (Some("run"), Some(true), Some(TOKEN)),
        "{request}"
    );
    let lines = common::audit_lines(&home);
    assert!(lines
        .iter()
        .any(|l| l["tool"] == "capability_allow" && l["client"]["name"] == "claude-code"));
}

#[test]
fn j476_depot_control_without_a_pool_says_what_is_missing() {
    token_file();
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let _ = home;
    let tui = Arc::new(Tui {
        policy: Mutex::default(),
        asked: Mutex::default(),
    });
    let server = server.with_session(tui.clone());
    // The server tells the session it has no pool the first time it asks.
    server.tools_for("claude-code");
    let said = tui.keyboard(true, "depot-control").unwrap_err();
    assert!(
        said.contains("--depot") && said.contains("token_file"),
        "{said}"
    );
    assert!(!global(&server).on("depot-control"));
    let r = call(
        &server,
        "capability_allow",
        json!({"capability": "depot-control"}),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("keyboard"), "{}", text(&r));
}

#[test]
fn j476_gates_needs_write_and_denying_write_takes_gates_with_it() {
    let (server, tui, _home) = rig();
    let said = tui.keyboard(true, "gates").unwrap_err();
    assert!(
        said.contains("write") && !global(&server).on("gates"),
        "{said}"
    );
    tui.keyboard(true, "write").unwrap();
    tui.keyboard(true, "gates").unwrap();
    assert!(global(&server).on("gates"));
    tui.keyboard(false, "write").unwrap();
    assert!(!global(&server).on("gates"), "gates cannot outlive write");
}

/// J4's command capabilities are known to the session: the keyboard switches each on and off, a
/// client is told it is not theirs to change, and `capability_list` shows every one.
#[test]
fn j476_every_command_capability_is_known_to_the_session() {
    let (server, tui, _home) = rig();
    let listed = call(&server, "capability_list", json!({})).unwrap();
    let text = format!("{listed:?}");
    for cap in [
        "route-pack",
        "route-install",
        "route-diff",
        "route-manifest",
        "route-export",
        "driver-new",
        "driver-import",
        "config-init",
        "project-init",
        "transfer-create",
        "logbook-new",
        "logbook-update",
        "memory-add",
        "memory-index",
        "skill-import",
        "session-prune",
        "extensions-test",
    ] {
        assert!(text.contains(cap), "capability_list shows {cap}");
        tui.keyboard(true, cap)
            .unwrap_or_else(|e| panic!("{cap} is known: {e}"));
        assert!(global(&server).on(cap), "{cap} is on");
        let r = call(&server, "capability_deny", json!({"capability": cap})).unwrap();
        assert_eq!(r.is_error, Some(true), "{cap} is not a client's to change");
        tui.keyboard(false, cap).unwrap();
        assert!(!global(&server).on(cap), "{cap} is off");
    }
}

#[test]
fn j476_an_unknown_capability_is_said_not_ignored() {
    let (server, tui, _home) = rig();
    let said = tui.keyboard(true, "teleport").unwrap_err();
    assert!(
        said.contains("teleport") && said.contains("session-list"),
        "{said}"
    );
    let r = call(
        &server,
        "capability_allow",
        json!({"capability": "teleport"}),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(global(&server), Caps::default());
}

/// The wire: a client that listed the tools is told with `notifications/tools/list_changed`
/// when a client or the keyboard changes the set.
#[test]
fn j476_the_client_is_told_tools_changed_without_reconnecting() {
    use rmcp::ServiceExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (server, tui, _home) = rig();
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
        // The keyboard too: the process asks the session on a short tick.
        tui.keyboard(true, "write").unwrap();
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
            Some("capabilities") => Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            ),
            _ => Err(
                "this client is not accepted: ask the user to accept it at the busfactory keyboard"
                    .into(),
            ),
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
    for (what, server) in [
        ("no link at all", plain),
        (
            "a link with no live session",
            gone.with_session(Arc::new(Gone)),
        ),
    ] {
        let listed = names(&server);
        assert!(
            listed.iter().any(|n| n == "capability_list"),
            "{what}: capability_list stays: {listed:?}"
        );
        for tool in ["capability_allow", "capability_deny"] {
            assert!(
                !listed.iter().any(|n| n == tool),
                "{what}: {tool} is not listed: {listed:?}"
            );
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
        assert!(
            !listed.iter().any(|n| n == tool),
            "{tool} is not listed for a client the keyboard has not accepted: {listed:?}"
        );
        let e = refusal(call(&server, tool, json!({"capability": "run"})));
        assert_eq!(e.code.0, -32602, "{tool}");
        assert!(
            e.message.contains("accept"),
            "the refusal says how to get accepted: {}",
            e.message
        );
    }
    assert!(!server.caps_for("claude-code").on("run"));
    let listed = call(&server, "capability_list", json!({}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(listed["accepted"], false, "{listed}");
}

/// The session as `Tui` answers it, until it is told to go away.
struct Flaky {
    inner: Tui,
    down: std::sync::atomic::AtomicBool,
}

impl SessionLink for Flaky {
    fn list(&self) -> Result<Value, String> {
        self.inner.list()
    }
    fn target(&self) -> Result<String, String> {
        self.inner.target()
    }
    fn call(&self, client: &str, request: Value) -> Result<Value, String> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the session went away".into());
        }
        self.inner.call(client, request)
    }
}

#[test]
fn j476_one_failed_ask_keeps_the_accept_and_a_second_one_ends_it() {
    use std::sync::atomic::Ordering::SeqCst;
    token_file();
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let link = Arc::new(Flaky {
        inner: Tui {
            policy: Mutex::default(),
            asked: Mutex::default(),
        },
        down: false.into(),
    });
    let server = server.with_session(link.clone());
    let can = |server: &Server| {
        names_for(server, "claude-code")
            .iter()
            .any(|n| n == "capability_allow")
    };
    assert!(can(&server), "accepted while the session answers");
    link.down.store(true, SeqCst);
    assert!(
        can(&server),
        "one ask the session did not answer (busy, or a reconnect) is not a revoke"
    );
    assert!(!can(&server), "two in a row are: the session is gone");
    let e = refusal(call(
        &server,
        "capability_allow",
        json!({"capability": "run"}),
    ));
    assert_eq!(e.code.0, -32602);
    link.down.store(false, SeqCst);
    assert!(
        can(&server),
        "and it is back when the session answers and still knows the client"
    );
}
