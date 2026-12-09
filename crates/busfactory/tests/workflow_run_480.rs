//! #480 (J10) from the command line: `run --workflow` takes `--approve` the way `workflow run` does, so a
//! scheduled child started by the MCP server can carry a person's yes for a step, and `workflow list`
//! names the runner instead of calling a scheduler workflow "not runnable".
#![cfg(unix)]

mod common;

use std::fs;
use std::path::Path;

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, ndjson, stderr};

const FAN_OUT: &str = include_str!("../../../fixtures/workflows/graph/fan-out.toml");

fn workflow(home: &Path, name: &str, text: &str) {
    let dir = home.join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

const HELD: &str = r#"
[[step]]
id = "a"
agent = "explore"
prompt = "look at {{input}}"

[[step]]
id = "b"
agent = "general"
prompt = "build {{prev.summary}}"

[[route]]
from = "a"
to = "b"

[approvals]
required_for = ["shell"]
"#;

#[test]
fn j480_run_workflow_takes_approve_and_the_held_step_runs() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "held", HELD);
    let script = h.join("s.ron");
    fs::write(&script, r#"[Text("found it"), Stop(EndTurn), Text("built"), Stop(EndTurn), Text("done"), Stop(EndTurn)]"#).unwrap();
    let mut c = command(h);
    c.args([
        "--json",
        "run",
        "--workflow",
        "held",
        "--approve",
        "b",
        "--script",
    ])
    .arg(&script)
    .args(["--", "the bug"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let agents: Vec<String> = ndjson(&out)
        .iter()
        .filter(|l| l["type"] == "RunStarted")
        .map(|l| l["agent"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        agents.iter().any(|a| a == "general"),
        "b was approved up front, so it ran: {agents:?}"
    );
}

#[test]
fn j480_workflow_list_names_the_runner_and_calls_a_scheduler_workflow_runnable() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "fan-out", FAN_OUT);
    let text = busfactory(h, &["workflow", "list"]);
    let said = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(!said.contains("not runnable"), "{said}");
    assert!(said.contains("scheduler"), "{said}");

    let json = busfactory(h, &["--json", "workflow", "list"]);
    let rows: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "fan-out")
        .unwrap();
    assert_eq!(row["runnable"], true, "{row}");
    assert_eq!(row["runner"], "scheduler", "{row}");
    assert!(row.get("not_runnable").is_none(), "{row}");
}
