//! #473 (J4): one of the command tools end to end. `project_init` is `busfactory init` behind
//! `--allow project-init`, over stdio on both protocol revisions and over loopback HTTP, and with
//! the flag off it is neither listed nor callable.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::{json, Value};

fn examples(home: &Path) -> bool {
    std::fs::read_dir(home.join("proj/.busfactory/workflows"))
        .map(|d| {
            d.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "toml"))
        })
        .unwrap_or(false)
}

#[test]
fn j473_stdio_runs_init_when_allowed() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = McpClient::start(
            home.path(),
            p,
            &["--allow", "project-init", "--confirm", "never"],
        );
        let tools = c.list_tools();
        assert!(
            tools.iter().any(|t| t["name"] == "project_init"),
            "{p:?}: not listed"
        );
        let r = c
            .call("project_init", json!({}))
            .unwrap_or_else(|e| panic!("{p:?}: {e:?}"));
        assert_ne!(r["isError"], true, "{p:?}: {r}");
        assert_eq!(r["structuredContent"]["exit_code"], 0, "{p:?}: {r}");
        assert!(examples(home.path()), "{p:?}: busfactory init did not run");
    }
}

#[test]
fn j473_flags_off_the_tool_is_neither_listed_nor_callable_over_stdio() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = McpClient::start(home.path(), p, &["--allow", "write", "--allow", "run"]);
        assert!(
            !c.list_tools().iter().any(|t| t["name"] == "project_init"),
            "{p:?}"
        );
        let e = c
            .call("project_init", json!({}))
            .expect_err("a tool that is off");
        assert_eq!(e.code, -32602, "{p:?}");
        assert!(!examples(home.path()), "{p:?}: it ran anyway");
    }
}

#[test]
fn j473_an_unknown_capability_is_a_usage_error_and_help_lists_the_new_ones() {
    let home = xdg_temp();
    let out = common::busfactory(home.path(), &["mcp", "--allow", "no-such-cap"]);
    assert_eq!(out.status.code(), Some(2));
    let help =
        String::from_utf8(common::busfactory(home.path(), &["mcp", "--help"]).stdout).unwrap();
    for cap in [
        "workflow-pack",
        "workflow-install",
        "agent-new",
        "config-init",
        "project-init",
        "handoff-create",
        "ledger-update",
        "memory-add",
        "memory-index",
        "skill-import",
        "session-prune",
        "extensions-test",
    ] {
        assert!(help.contains(cap), "mcp --help does not list {cap}");
    }
}

/// A minimal loopback client: one POST per call.
fn post(addr: &str, token: &str, body: &Value, name: Option<&str>) -> Value {
    let body = body.to_string();
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         Authorization: Bearer {token}\r\nMCP-Protocol-Version: 2026-07-28\r\nMcp-Method: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        if name.is_some() { "tools/call" } else { "tools/list" },
        body.len()
    );
    if let Some(n) = name {
        head.push_str(&format!("Mcp-Name: {n}\r\n"));
    }
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(format!("{head}\r\n{body}").as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (_, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
    body.lines()
        .map(|l| l.strip_prefix("data:").unwrap_or(l).trim())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("no JSON-RPC message in {text:?}"))
}

#[test]
fn j473_loopback_http_runs_init_when_allowed() {
    let home = xdg_temp();
    let token = "test-token-0123456789abcdef";
    let mut cmd = mcp_command(
        home.path(),
        &[
            "--http",
            "127.0.0.1:0",
            "--allow",
            "project-init",
            "--confirm",
            "never",
        ],
    );
    cmd.env("BUSFACTORY_MCP_TOKEN", token)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("start busfactory mcp");
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let addr = first
        .trim()
        .strip_prefix("busfactory mcp listening on http://")
        .and_then(|r| r.strip_suffix("/mcp"))
        .unwrap_or_else(|| panic!("first line {first:?}"))
        .to_owned();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": { "name": "http-test", "version": "1" },
    });
    let listed = post(
        &addr,
        token,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta } }),
        None,
    );
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "project_init"),
        "{listed}"
    );
    let called = post(
        &addr,
        token,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "project_init", "arguments": {}, "_meta": meta } }),
        Some("project_init"),
    );
    assert_ne!(called["result"]["isError"], true, "{called}");
    assert!(
        examples(home.path()),
        "busfactory init did not run over HTTP"
    );
    let _ = child.kill();
    let _ = child.wait();
}
