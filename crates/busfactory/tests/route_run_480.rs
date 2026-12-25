//! #480 (J10) from the command line: `run --route` takes `--approve` the way `route run` does, so a
//! scheduled child started by the MCP server can carry a person's yes for a stop, and `route list`
//! names the runner instead of calling a scheduler route "not runnable".
#![cfg(unix)]

mod common;

use std::fs;
use std::path::Path;

use busfactory_core::route::durable::peek;
use busfactory_core::route::sched::EventKind;
use busfactory_testkit::xdg_temp;
use common::{busfactory, command, ndjson, stderr};

const FAN_OUT: &str = include_str!("../../../fixtures/routes/graph/fan-out.toml");

fn route(home: &Path, name: &str, text: &str) {
    let dir = home.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

const HELD: &str = r#"
[[stop]]
id = "a"
driver = "explore"
prompt = "look at {{input}}"

[[stop]]
id = "b"
driver = "general"
prompt = "build {{prev.summary}}"

[[connection]]
from = "a"
to = "b"

[approvals]
required_for = ["shell"]
"#;

#[test]
fn j480_run_route_takes_approve_and_the_held_stop_runs() {
    let home = xdg_temp();
    let h = home.path();
    route(h, "held", HELD);
    let script = h.join("s.ron");
    fs::write(&script, r#"[Text("found it"), Stop(EndTurn), Text("built"), Stop(EndTurn), Text("done"), Stop(EndTurn)]"#).unwrap();
    let mut c = command(h);
    c.args([
        "--json",
        "run",
        "--route",
        "held",
        "--approve",
        "b",
        "--script",
    ])
    .arg(&script)
    .args(["--", "the bug"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let drivers: Vec<String> = ndjson(&out)
        .iter()
        .filter(|l| l["type"] == "ShiftStarted")
        .map(|l| l["driver"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        drivers.iter().any(|a| a == "general"),
        "b was approved up front, so it ran: {drivers:?}"
    );
}

#[test]
fn j480_route_list_names_the_runner_and_calls_a_scheduler_route_runnable() {
    let home = xdg_temp();
    let h = home.path();
    route(h, "fan-out", FAN_OUT);
    let text = busfactory(h, &["route", "list"]);
    let said = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(!said.contains("not runnable"), "{said}");
    assert!(said.contains("scheduler"), "{said}");

    let json = busfactory(h, &["--json", "route", "list"]);
    let rows: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "fan-out")
        .unwrap();
    assert_eq!(row["runnable"], true, "{row}");
    assert_eq!(row["runner"], "route_scheduler", "{row}");
    assert!(row.get("not_runnable").is_none(), "{row}");
}

const WIDE: &str = r#"
[[stop]]
id = "plan"
driver = "plan"
prompt = "plan {{input}}"

[[stop]]
id = "a"
driver = "explore"
prompt = "a {{stops.plan.summary}}"

[[stop]]
id = "b"
driver = "explore"
prompt = "b {{stops.plan.summary}}"

[[stop]]
id = "c"
driver = "explore"
prompt = "c {{stops.plan.summary}}"

[[connection]]
from = "plan"
to = "a"

[[connection]]
from = "plan"
to = "b"

[[connection]]
from = "plan"
to = "c"

[limits]
max_parallel = 3
"#;

fn run_wide(extra: &[&str]) -> usize {
    let home = xdg_temp();
    let h = home.path();
    route(h, "wide", WIDE);
    let script = h.join("s.ron");
    fs::write(
        &script,
        format!("[{}]", [r#"Text("ok"), Stop(EndTurn)"#; 6].join(", ")),
    )
    .unwrap();
    let mut c = command(h);
    c.args(["--json", "run", "--route", "wide"])
        .args(extra)
        .arg("--script")
        .arg(&script)
        .args(["--", "the bug"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // The most stops the journal has running at once, from its started and finished events.
    let root = fs::read_dir(h.join(".local/state"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("route-runs"))
        .find(|p| p.is_dir())
        .unwrap_or_else(|| h.join(".local/state/busfactory/route-runs"));
    let id = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .next()
        .expect("a journey was journaled")
        .file_name();
    let seen = peek(&root, id.to_str().unwrap().parse().unwrap()).unwrap();
    let (mut now, mut most) = (0usize, 0usize);
    for e in seen.route_scheduler.events() {
        match e.kind {
            EventKind::Started => now += 1,
            EventKind::Finished => now = now.saturating_sub(1),
            _ => {}
        }
        most = most.max(now);
    }
    most
}

#[test]
fn j480_the_scheduler_never_runs_more_stops_at_once_than_the_cap() {
    // The route allows three at once; the control shows the journal does see them.
    assert_eq!(run_wide(&[]), 3);
    // The server's cap goes to the child as --max-parallel, and the journal never shows more.
    assert_eq!(run_wide(&["--max-parallel", "1"]), 1);
}
