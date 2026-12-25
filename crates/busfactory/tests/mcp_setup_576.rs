#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::json;

fn client_config(dir: &Path) -> PathBuf {
    let token = dir.join("token");
    std::fs::write(&token, "alice-token-0123456789").unwrap();
    let config = dir.join("depot.toml");
    std::fs::write(
        &config,
        format!("[client]\nurl = \"http://127.0.0.1:9\"\ntoken_file = {token:?}\n"),
    )
    .unwrap();
    config
}

#[test]
fn the_setup_tools_answer_when_the_settings_are_beside_the_depot_config() {
    let home = xdg_temp();
    let config = client_config(home.path());
    std::fs::write(
        home.path().join("setup.toml"),
        "address = \"10.0.0.1\"\ncoordinator_image = \"10.0.0.1:5000/busfactory:lab\"\nbuild_root = \"/src/busfactory\"\n",
    )
    .unwrap();
    let mut cmd = mcp_command(
        home.path(),
        &[
            "--depot",
            "--allow",
            "depot-setup",
            "--config",
            config.to_str().unwrap(),
        ],
    );
    cmd.env_remove("DEPOT_CONFIG");
    let mut c = McpClient::spawn(cmd, Protocol::V2026_07_28, home.path());
    let reply = c
        .call(
            "depot_setup_plan",
            json!({ "hosts": [{ "name": "bf-no-such-host.invalid" }] }),
        )
        .expect("depot_setup_plan");
    assert_ne!(reply["isError"], true, "{reply}");
    let answer = &reply["structuredContent"];
    assert_eq!(answer["ready"], false, "{answer}");
    assert_eq!(answer["questions"].as_array().unwrap().len(), 1, "{answer}");
}

#[test]
fn asking_for_the_setup_tools_without_settings_stops_the_start_and_says_where_they_go() {
    let home = xdg_temp();
    let config = client_config(home.path());
    let mut cmd = mcp_command(
        home.path(),
        &[
            "--depot",
            "--allow",
            "depot-setup",
            "--config",
            config.to_str().unwrap(),
        ],
    );
    let out = cmd
        .env_remove("DEPOT_CONFIG")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("setup.toml"), "{said}");
}
