//! #420: `busfactory mcp --devq` over real stdio. This build has no coordinator client yet, so
//! every call that needs the pool answers `coordinator_unavailable`; the tools themselves are
//! covered against the in-memory pool in `aibus-mcp`'s `devq_tools_420`.

mod common;

use aibus_testkit::xdg_temp;
use common::mcp_client::{lines_that_are_not_json_rpc, mcp_command, McpClient, Protocol};
use serde_json::json;

#[test]
fn both_protocols_list_the_devq_tools_and_stdout_stays_json_rpc() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut cmd = mcp_command(home.path(), &["--devq"]);
        cmd.env("AIBUS_LOG", "trace").env_remove("DEVQ_CONFIG");
        let mut c = McpClient::spawn(cmd, p, home.path());
        if p == Protocol::V2025_11_25 {
            c.initialize_legacy().expect("initialize");
        }
        let tools = c.list_tools();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(
            names.contains(&"workflow_list"),
            "devq adds to the server: {names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| n.starts_with("devq_")).count(),
            10,
            "{names:?}"
        );

        let down = c.call("devq_list", json!({})).expect("devq_list");
        assert_eq!(down["isError"], true, "{down}");
        assert!(
            down["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("coordinator_unavailable"),
            "{down}"
        );
        let bad = c
            .call("devq_wait", json!({"job_id": "x", "timeout_ms": 60000}))
            .unwrap_err();
        assert_eq!(bad.code, -32602);

        let (done, lines) = c.finish();
        assert_eq!(lines_that_are_not_json_rpc(&lines), Vec::<String>::new());
        assert!(done.status.success(), "{:?}\n{}", done.status, done.stderr);
    }
}

#[test]
fn without_the_flag_there_is_no_devq_tool() {
    let home = xdg_temp();
    let mut c = McpClient::v2026_07_28(home.path(), &[]);
    assert!(!c
        .list_tools()
        .iter()
        .any(|t| t["name"].as_str().unwrap().starts_with("devq_")));
}

#[test]
fn the_config_flag_names_the_devq_config_and_a_bad_one_stops_the_start() {
    let home = xdg_temp();
    let config = home.path().join("devq.toml");
    std::fs::write(&config, "[client]\nnope = 1\n").unwrap();
    let out = common::aibus(
        home.path(),
        &["mcp", "--devq", "--config", config.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(out.stdout.is_empty());
    assert!(
        common::stderr(&out).contains("nope"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn devq_is_stdio_only() {
    let home = xdg_temp();
    let out = common::aibus(home.path(), &["mcp", "--devq", "--http", "127.0.0.1:0"]);
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(
        common::stderr(&out).contains("stdio"),
        "{}",
        common::stderr(&out)
    );
}
