//! #493: `busfactory mcp --depot` with a depot config that has no `client.token_file` used to exit
//! before the client could say anything, so it only ever saw "Connection closed". It now starts
//! without the depot tools and the reason is in `initialize` and in the refusal of a `depot_*` call.
//! On a terminal it still exits with the message.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use serde_json::{json, Value};

fn config_without_token(home: &Path) -> PathBuf {
    let config = home.join("depot.toml");
    std::fs::write(&config, "[client]\nurl = \"http://127.0.0.1:1\"\n").unwrap();
    config
}

fn start(home: &Path, config: &Path, extra: &[&str]) -> McpClient {
    let mut args = vec!["--depot", "--config", config.to_str().unwrap()];
    args.extend(extra);
    let mut cmd = mcp_command(home, &args);
    cmd.env_remove("DEPOT_CONFIG").current_dir(home);
    McpClient::spawn(cmd, Protocol::V2025_11_25, home)
}

#[test]
fn j493_a_missing_token_file_starts_the_server_without_the_depot_tools() {
    let home = xdg_temp();
    let config = config_without_token(home.path());
    let mut c = start(home.path(), &config, &[]);
    let hello = c.initialize_legacy().expect("initialize");
    let text = hello["instructions"].as_str().unwrap();
    assert!(text.contains("client.token_file"), "{text}");
    assert!(text.contains(config.to_str().unwrap()), "{text}");
    assert!(text.contains("depot tools are off"), "{text}");
    assert!(
        !text.contains("sends the workspace to a bus fleet"),
        "{text}"
    );
    let tools = c.list_tools();
    assert!(!tools.is_empty(), "the other tools are still there");
    assert!(
        !tools
            .iter()
            .any(|t| t["name"].as_str().unwrap().starts_with("depot_")),
        "{tools:?}"
    );
}

#[test]
fn j493_a_depot_call_is_refused_with_the_reason() {
    let home = xdg_temp();
    let config = config_without_token(home.path());
    let mut c = start(home.path(), &config, &["--allow", "depot-control"]);
    c.initialize_legacy().expect("initialize");
    for tool in ["depot_status", "depot_cancel"] {
        let reply: Value = c.call(tool, json!({"ticket_id": "j1"})).expect(tool);
        assert_eq!(reply["isError"], true, "{tool}: {reply}");
        let text = reply["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("client.token_file"), "{tool}: {text}");
    }
}

#[test]
fn j493_a_token_file_that_cannot_be_read_gets_the_same_treatment() {
    let home = xdg_temp();
    let config = home.path().join("depot.toml");
    std::fs::write(
        &config,
        "[client]\nurl = \"http://127.0.0.1:1\"\ntoken_file = \"/nonexistent/depot-token\"\n",
    )
    .unwrap();
    let mut c = start(home.path(), &config, &[]);
    let hello = c.initialize_legacy().expect("initialize");
    assert!(
        hello["instructions"]
            .as_str()
            .unwrap()
            .contains("/nonexistent/depot-token"),
        "{hello}"
    );
}

#[test]
fn j493_on_a_terminal_the_start_still_exits_with_the_message() {
    let home = xdg_temp();
    let config = config_without_token(home.path());
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap()
    };
    let mut cmd = mcp_command(
        home.path(),
        &["--depot", "--config", config.to_str().unwrap()],
    );
    cmd.env_remove("DEPOT_CONFIG")
        .current_dir(home.path())
        .stdin(Stdio::from(slave()))
        .stdout(Stdio::from(slave()))
        .stderr(Stdio::from(slave()));
    let mut child = cmd.spawn().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(status.and_then(|s| s.code()), Some(2), "it kept running");
}
