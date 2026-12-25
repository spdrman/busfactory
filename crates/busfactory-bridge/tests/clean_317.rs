//! #317: text from a trace or from the project reaches the webview with every control, bidi and
//! zero-width character written out, and no error names a directory.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_bridge::controls::{routes, Dirs};
use busfactory_bridge::designer::Designer;
use busfactory_bridge::Bridge;
use busfactory_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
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
        journey_id: Uuid::from_u128(1),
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
    push(EventKind::DriverStarted, &|e| {
        e.driver_id = Some(hostile("lead"));
        e.data = json!({ "role": hostile("lead") });
    });
    push(EventKind::TaskDelegated, &|e| {
        e.driver_id = Some(hostile("lead"));
        e.native.tool_use_id = Some(hostile("toolu_A"));
    });
    push(EventKind::DriverStarted, &|e| {
        e.driver_id = Some(hostile("child"));
        e.parent_driver_id = Some(hostile("lead"));
        e.parent_tool_use_id = Some(hostile("toolu_A"));
    });
    push(EventKind::ToolStarted, &|e| {
        e.driver_id = Some(hostile("child"));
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
        .find(|n| n["driver_id"].as_str().unwrap().starts_with("child"))
        .unwrap();
    // The webview sends back what it was given.
    let tools = ask(
        &mut bridge,
        json!({ "cmd": "driver_tools", "run": "run-a", "attempt_id": child["attempt_id"],
                "driver_id": child["driver_id"], "offset": 0 }),
    );
    assert_eq!(tools["reply"]["total"], 1, "{tools}");
    let edge = ask(
        &mut bridge,
        json!({ "cmd": "edge", "run": "run-a", "attempt_id": child["attempt_id"],
                "child": child["driver_id"] }),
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
fn a_route_file_name_cannot_carry_a_hidden_character_into_the_list_317() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let d = Dirs {
        extensions: root.join("data/extensions"),
        policy: root.join("config/extension-policy.toml"),
        config: root.join("config"),
        project: root.join("project"),
        runs: root.join("state/route-runs"),
        worktrees: root.join("cache/worktrees"),
    };
    let flows = d.project.join(".busfactory/routes");
    fs::create_dir_all(&flows).unwrap();
    fs::write(
        flows.join(format!("{}.toml", hostile("ship"))),
        "not toml [",
    )
    .unwrap();
    let found = routes(&d, None);
    assert_eq!(found.len(), 1);
    let mut left = Vec::new();
    dirty(&serde_json::to_value(&found).unwrap(), &mut left);
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn the_timeline_replies_are_clean_and_their_ids_still_filter_317() {
    let tmp = tempfile::tempdir().unwrap();
    write_run(tmp.path());
    let mut bridge = Bridge::new(tmp.path());
    let graph = ask(&mut bridge, json!({ "cmd": "graph", "run": "run-a" }));
    let child = graph["reply"]["delta"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["driver_id"].as_str().unwrap().starts_with("child"))
        .unwrap()
        .clone();
    let (attempt, driver) = (child["attempt_id"].clone(), child["driver_id"].clone());
    let key = format!("{}/{}", attempt.as_str().unwrap(), driver.as_str().unwrap());
    let spans = ask(
        &mut bridge,
        json!({ "cmd": "spans", "run": "run-a", "collapsed": [key], "offset": 0, "reveal": key }),
    );
    let rows = spans["reply"]["spans"].as_array().unwrap();
    assert!(
        rows.iter().any(|s| s["collapsed"] == true),
        "the cleaned key folds its driver: {spans}"
    );
    assert!(spans["reply"]["reveal"].is_u64(), "{spans}");
    let metrics = ask(
        &mut bridge,
        json!({ "cmd": "metrics", "run": "run-a", "attempt_id": attempt, "driver_id": driver }),
    );
    assert_eq!(metrics["reply"]["metrics"]["tools"], 1, "{metrics}");
    let filter = |driver_id: Value, tool_use_id: Value| {
        json!({ "cmd": "rows", "run": "run-a", "filter": {
            "attempt_id": null, "driver_id": driver_id, "tool_use_id": tool_use_id, "kind": null,
            "level": null, "failures": false, "search": "" } })
    };
    let all = ask(&mut bridge, filter(Value::Null, Value::Null));
    let tool = all["reply"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["event"]["kind"] == "tool_started")
        .unwrap()["event"]["tool_use_id"]
        .clone();
    let mine = ask(&mut bridge, filter(driver.clone(), Value::Null));
    assert_eq!(mine["reply"]["matched"], 2, "{mine}");
    // With the attempt set too, the rows come from the driver's own index, keyed by the raw id.
    let mut indexed = filter(driver, Value::Null);
    indexed["filter"]["attempt_id"] = attempt;
    let indexed = ask(&mut bridge, indexed);
    assert_eq!(indexed["reply"]["matched"], 2, "{indexed}");
    let one = ask(&mut bridge, filter(Value::Null, tool));
    assert_eq!(one["reply"]["matched"], 1, "{one}");
}

/// The designer's listing, findings, diff and refusals. A draft is not here: it is the text being
/// edited, and writing characters out would change the file it is saved to.
#[test]
fn what_the_designer_shows_is_clean_and_names_no_directory_317() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join(hostile("demo"));
    let config = tmp.path().join("config");
    let flows = project.join(".busfactory/routes");
    fs::create_dir_all(&flows).unwrap();
    fs::create_dir_all(config.join("drivers")).unwrap();
    fs::write(
        config.join("drivers/helper.md"),
        format!(
            "---\nname: helper\ndescription: {}\n---\nHelp.\n",
            hostile("helps")
        ),
    )
    .unwrap();
    fs::write(
        flows.join("fix.toml"),
        format!(
            "name = \"fix\"\ndescription = \"{}\"\n[[stop]]\ndriver = \"general\"\nprompt = \"{{{{input}}}}\"\ngate = \"{}\"\n",
            hostile("Fix it"),
            hostile("make check")
        ),
    )
    .unwrap();
    fs::write(flows.join(format!("{}.toml", hostile("bad"))), "not toml [").unwrap();
    let designer = Designer::new(Some(project), config);
    let send = |command: Value| -> Value {
        let request = json!({ "schema_version": 1, "command": command }).to_string();
        let text = designer.handle_json(&request);
        assert!(!text.contains(tmp.path().to_str().unwrap()), "{text}");
        serde_json::from_str(&text).unwrap()
    };
    let clean = |v: &Value| {
        let mut found = Vec::new();
        dirty(v, &mut found);
        assert!(found.is_empty(), "{found:?} in {v}");
    };

    let list = send(json!({ "op": "list" }));
    assert_eq!(
        list["reply"]["routes"].as_array().unwrap().len(),
        2,
        "{list}"
    );
    assert!(list["reply"]["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "helper"));
    clean(&list);

    let from = json!({ "scope": "project", "name": "fix" });
    let opened = send(json!({ "op": "open", "from": from }));
    clean(&opened["reply"]["check"]);
    let draft = opened["reply"]["draft"].clone();
    let to = json!({ "scope": "project", "name": "copy" });
    // What the person reads before saying yes to a gate.
    let checked = send(json!({ "op": "check", "to": to, "from": from, "draft": draft }));
    assert_eq!(
        checked["reply"]["new_gates"].as_array().unwrap().len(),
        1,
        "{checked}"
    );
    clean(&checked);
    let refused = send(json!({
        "op": "save", "to": to, "from": from, "draft": draft, "expected": null
    }));
    assert_eq!(refused["status"], "error", "{refused}");
    clean(&refused);
}

/// Replay, compare and diagnostics read two more files of a run, `journey-manifest.json` and
/// `evaluation.json`, and word tool and driver names into their own sentences (#314, #315).
#[test]
fn replay_compare_and_diagnostics_replies_are_clean_317() {
    let tmp = tempfile::tempdir().unwrap();
    write_run(tmp.path());
    let dir = tmp.path().join("run-a");
    let mut events: String = fs::read_to_string(dir.join("events.jsonl")).unwrap();
    // Enough failed calls of one hostile tool by one hostile driver for a suggestion to name both.
    let last: TraceEvent = serde_json::from_str(events.lines().last().unwrap()).unwrap();
    for n in 1..=3u128 {
        let mut e = last.clone();
        e.event_id = Uuid::from_u128(last.event_id.as_u128() + (n << 64));
        e.position = last.position + n as u64;
        e.kind = EventKind::ToolFailed;
        e.driver_id = Some(hostile("child"));
        e.native.tool_use_id = Some(hostile(&format!("toolu_F{n}")));
        e.data = json!({ "tool": hostile("Grep") });
        events.push_str(&format!("{}\n", serde_json::to_string(&e).unwrap()));
    }
    fs::write(dir.join("events.jsonl"), events).unwrap();
    let fact = |s: &str| json!({ "value": hostile(s) });
    fs::write(
        dir.join("journey-manifest.json"),
        json!({
            "manifest_version": 2,
            "execution": { "rerun_of": fact("run-0") },
            "route": { "name": fact("ship"), "revision": { "unknown": hostile("why") },
                          "plan_hash": { "not_applicable": hostile("none") } },
            "busfactory": { "version": fact("0.3.0") },
            "runtimes": [{ "id": hostile("codex"), "version": fact("1"),
                           "extension_version": { "unknown": hostile("why") } }],
            "host": { "os": fact("linux"), "arch": fact("x86_64") },
            "repository": { "base_commit": fact("abc") },
            "environment": { "variable_names": [hostile("HOME")], "fingerprint": hostile("sha") },
        })
        .to_string(),
    )
    .unwrap();
    let result = json!({
        "result_version": 1, "suite": hostile("s"), "suite_version": 1, "case_id": hostile("c1"),
        "variant": hostile("v"), "journey_ids": [Uuid::from_u128(1)],
        "context": { "repository_revision": hostile("abc"), "extension_version": hostile("1"),
                     "cli_version": hostile("2"), "concurrent_runs": 1, "cache_note": null },
        "assessor": { "type": "deterministic", "tool": "t", "version": "1" },
        "verdict": "fail",
        "checks": [{ "kind": "unit_tests", "name": hostile("test"), "outcome": "fail" }],
        "assessments": [], "metrics": [], "privacy": "metadata_only",
    });
    let mut bridge = Bridge::new(tmp.path());
    // Once with a result that is read, once with one that is refused and echoed in the reason.
    for evaluation in [result.to_string(), format!("{{\"{}\": ", hostile("k"))] {
        fs::write(dir.join("evaluation.json"), evaluation).unwrap();
        for command in [
            json!({ "cmd": "replay", "run": "run-a", "at": null, "speed": 1 }),
            json!({ "cmd": "compare", "a": "run-a", "b": "run-a" }),
            json!({ "cmd": "diagnose", "run": "run-a" }),
        ] {
            let v = ask(&mut bridge, command);
            assert_eq!(v["status"], "ok", "{v}");
            let text = v.to_string();
            assert!(!text.contains(tmp.path().to_str().unwrap()), "{text}");
            // Not vacuous: something hostile was shown, written out.
            assert!(text.contains("u{202e}"), "{text}");
        }
    }
    let found = ask(&mut bridge, json!({ "cmd": "diagnose", "run": "run-a" }));
    assert!(
        !found["reply"]["diagnostics"]["suggestions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{found}"
    );
    for command in [
        json!({ "cmd": "replay", "run": "nope", "at": null, "speed": 1 }),
        json!({ "cmd": "compare", "a": "run-a", "b": "nope" }),
        json!({ "cmd": "diagnose", "run": "nope" }),
    ] {
        let v = ask(&mut bridge, command);
        assert_eq!(v["status"], "error", "{v}");
        assert!(!v.to_string().contains(tmp.path().to_str().unwrap()), "{v}");
    }
}
