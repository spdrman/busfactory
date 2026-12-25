//! The events `busfactory run --json` prints are read by `busfactory mcp` to tell where a run
//! stands. Both sides here are the shipped ones: the real binary as the child, on the fake provider.

mod common;

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::json;

#[test]
fn the_status_of_an_execution_follows_the_events_the_real_child_prints() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        std::fs::create_dir_all(home.path().join("proj")).unwrap();
        let mut c = McpClient::spawn(
            mcp_command(home.path(), &["--allow", "run"]),
            p,
            home.path(),
        );
        match p {
            Protocol::V2026_07_28 => drop(c.discover().expect("discover")),
            Protocol::V2025_11_25 => drop(c.initialize_legacy().expect("initialize")),
        }
        let started = c
            .call(
                "driver_run",
                json!({ "name": "explore", "input": "map this repo" }),
            )
            .expect("driver_run");
        let execution = started["structuredContent"]["execution"]
            .as_str()
            .expect("a handle")
            .to_owned();
        let mut status = json!(null);
        for _ in 0..120 {
            let r = c
                .call(
                    "execution_status",
                    json!({ "execution": execution, "wait_ms": 5000 }),
                )
                .expect("execution_status");
            status = r["structuredContent"].clone();
            if !status["exit_code"].is_null() {
                break;
            }
        }
        assert_eq!(status["execution"], execution.as_str(), "{p:?}: {status}");
        assert_eq!(status["exit_code"], 0, "{p:?}: {status}");
        assert_eq!(status["status"], "completed", "{p:?}: {status}");
        assert!(
            status["usage"]["output_tokens"].as_u64().unwrap_or(0) > 0,
            "{p:?}: {status}"
        );
        let (done, _) = c.finish();
        assert!(done.status.success(), "{p:?}: {}", done.stderr);
    }
}
