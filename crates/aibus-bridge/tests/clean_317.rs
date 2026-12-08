//! #317: text from a trace or from the project reaches the webview with every control, bidi and
//! zero-width character written out, and no error names a directory.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use aibus_bridge::controls::{workflows, Dirs};
use aibus_bridge::Bridge;
use aibus_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
use serde_json::{json, Value};
use uuid::Uuid;

/// A bidi override, a zero-width space and the line separator.
const BAD: &str = "\u{202e}\u{200b}\u{2028}";

fn hostile(s: &str) -> String {
    format!("{s}{BAD}")
}

/// One run in which every string a CLI could choose carries the characters of `BAD`.
fn write_run(root: &Path) {
    let attempt = AttemptRef {
        workflow_run_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        parent_attempt_id: None,
        provider_extension: hostile("org.test"),
    };
    let mut ids = EventIds::default();
    let mut text = String::new();
    let mut push = |kind: EventKind, f: &dyn Fn(&mut TraceEvent)| {
        let n = text.lines().count() as u64 + 1;
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + n);
        let mut e = TraceEvent::new(
            &attempt,
            ids.next(at, &[&n.to_le_bytes()]),
            kind,
            Origin::CliStream,
            Visibility::Observed,
            at,
            "test/1",
        );
        e.observed_at = hostile(&e.observed_at);
        e.occurred_at = Some(hostile("then"));
        f(&mut e);
        text.push_str(&format!("{}\n", serde_json::to_string(&e).unwrap()));
    };
    push(EventKind::AttemptStarted, &|_| {});
    push(EventKind::AgentStarted, &|e| {
        e.agent_id = Some(hostile("lead"));
        e.data = json!({ "role": hostile("lead") });
    });
    push(EventKind::TaskDelegated, &|e| {
        e.agent_id = Some(hostile("lead"));
        e.native.tool_use_id = Some(hostile("toolu_A"));
    });
    push(EventKind::AgentStarted, &|e| {
        e.agent_id = Some(hostile("child"));
        e.parent_agent_id = Some(hostile("lead"));
        e.parent_tool_use_id = Some(hostile("toolu_A"));
    });
    push(EventKind::ToolStarted, &|e| {
        e.agent_id = Some(hostile("child"));
        e.native.tool_use_id = Some(hostile("toolu_R"));
        e.data = json!({ "tool": hostile("Read") });
    });
    push(EventKind::GapDetected, &|e| {
        e.data = json!({ "reason": hostile("lost") });
    });
    let dir = root.join("run-a");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("events.jsonl"), text).unwrap();
}

/// Every string in `v` that still holds one of the characters.
fn dirty(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) if s.chars().any(|c| BAD.contains(c)) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|v| dirty(v, out)),
        Value::Object(o) => o.values().for_each(|v| dirty(v, out)),
        _ => {}
    }
}

fn ask(bridge: &mut Bridge, command: Value) -> Value {
    let request = json!({ "schema_version": 1, "command": command }).to_string();
    let v: Value = serde_json::from_str(&bridge.handle_json(&request)).unwrap();
    let mut found = Vec::new();
    dirty(&v, &mut found);
    assert!(found.is_empty(), "{command}: {found:?}");
    v
}

#[test]
fn no_reply_carries_a_hidden_character_and_the_cleaned_ids_still_resolve_317() {
    let tmp = tempfile::tempdir().unwrap();
    write_run(tmp.path());
    let mut bridge = Bridge::new(tmp.path());
    ask(&mut bridge, json!({ "cmd": "list_runs" }));
    ask(&mut bridge, json!({ "cmd": "projection", "run": "run-a" }));
    ask(&mut bridge, json!({ "cmd": "events", "run": "run-a" }));
    let graph = ask(&mut bridge, json!({ "cmd": "graph", "run": "run-a" }));
    let nodes = graph["reply"]["delta"]["nodes"].as_array().unwrap();
    let child = nodes
        .iter()
        .find(|n| n["agent_id"].as_str().unwrap().starts_with("child"))
        .unwrap();
    // The webview sends back what it was given.
    let tools = ask(
        &mut bridge,
        json!({ "cmd": "agent_tools", "run": "run-a", "attempt_id": child["attempt_id"],
                "agent_id": child["agent_id"], "offset": 0 }),
    );
    assert_eq!(tools["reply"]["total"], 1, "{tools}");
    let edge = ask(
        &mut bridge,
        json!({ "cmd": "edge", "run": "run-a", "attempt_id": child["attempt_id"],
                "child": child["agent_id"] }),
    );
    assert_eq!(edge["status"], "ok", "{edge}");
}

#[test]
fn an_unknown_run_is_refused_without_naming_the_directory_317() {
    let tmp = tempfile::tempdir().unwrap();
    write_run(tmp.path());
    let mut bridge = Bridge::new(tmp.path());
    for command in ["graph", "events", "projection"] {
        let v = ask(&mut bridge, json!({ "cmd": command, "run": "nope" }));
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains("nope"), "{message}");
        assert!(!message.contains(tmp.path().to_str().unwrap()), "{message}");
    }
}

#[test]
fn a_workflow_file_name_cannot_carry_a_hidden_character_into_the_list_317() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let d = Dirs {
        extensions: root.join("data/extensions"),
        policy: root.join("config/extension-policy.toml"),
        config: root.join("config"),
        project: root.join("project"),
        runs: root.join("state/workflow-runs"),
        worktrees: root.join("cache/worktrees"),
    };
    let flows = d.project.join(".aibus/workflows");
    fs::create_dir_all(&flows).unwrap();
    fs::write(
        flows.join(format!("{}.toml", hostile("ship"))),
        "not toml [",
    )
    .unwrap();
    let found = workflows(&d, None);
    assert_eq!(found.len(), 1);
    let mut left = Vec::new();
    dirty(&serde_json::to_value(&found).unwrap(), &mut left);
    assert!(left.is_empty(), "{left:?}");
}
