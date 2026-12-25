//! Every `--json` output of 06 section 4 that exists, validated against `docs/schemas/cli/`.
//! `transfer` and `memory recall` are checked in `continuity_cli.rs`, next to the commands'
//! other behaviour.

mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::schema::{assert_valid, check};
use common::{busfactory, command, ndjson, stderr};
use serde_json::{json, Value};

fn out_json(out: &std::process::Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)))
}

#[test]
fn the_checker_catches_what_the_schemas_ask_for() {
    assert!(check(
        "doctor",
        &json!({"checks": [{"name": "a", "ok": true, "detail": "x"}]})
    )
    .is_empty());
    assert!(!check("doctor", &json!({"checks": []})).is_empty());
    assert!(!check(
        "doctor",
        &json!({"checks": [{"name": "a", "ok": "yes", "detail": "x"}]})
    )
    .is_empty());
    assert!(!check("session-list", &json!([{"id": "x"}])).is_empty());
    let finished = json!({"type": "ShiftFinished", "t": "2026-11-08T00:00:00.000Z"});
    assert!(
        !check("run-event", &finished).is_empty(),
        "missing fields must fail"
    );
    // An event of a type the schema does not list only needs `type` and `t`.
    assert!(check(
        "run-event",
        &json!({"type": "HookFired", "t": "2026-11-08T00:00:00.000Z"})
    )
    .is_empty());
    assert!(!check("run-event", &json!({"type": "HookFired", "t": "yesterday"})).is_empty());
    assert!(!check("account-test", &json!({"name": "a", "ok": false})).is_empty());
}

#[test]
fn every_event_of_a_run_validates_and_the_listed_ones_carry_their_fields() {
    let home = xdg_temp();
    let out = busfactory(
        home.path(),
        &["run", "--json", "--driver", "explore", "map this repo"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let lines = ndjson(&out);
    for l in &lines {
        assert_valid("run-event", l);
    }
    for kind in [
        "ShiftStarted",
        "Stream",
        "ToolCallRequested",
        "ToolCallFinished",
        "ShiftFinished",
        "SessionEnd",
    ] {
        assert!(lines.iter().any(|l| l["type"] == kind), "no {kind}");
    }
}

#[test]
fn the_events_the_fake_run_does_not_produce_validate_too() {
    // The shapes of 06 section 2 that need a navigator, an instructor or a permission prompt.
    for e in [
        json!({"type":"NavigatorAnswered","t":"2026-11-07T23:48:05.012Z","junction":1315,"kind":"which_file","choice":"src/auth.ts","p":0.94,"verdict":"sharp"}),
        json!({"type":"InstructorSpoke","t":"2026-11-07T23:48:05.012Z","checkpoint":"before_plan","advice":"plan skips auth","tokens_read":122000}),
        json!({"type":"PermissionNeeded","t":"2026-11-07T23:48:05.012Z","id":"01JC0000000000000000000000","shift":"01JC0000000000000000000001","tool":"bash","input":{"command":"cargo test"}}),
        json!({"type":"PermissionDecided","t":"2026-11-07T23:48:05.012Z","id":"01JC0000000000000000000000","decision":"denied","reason":"no tty"}),
    ] {
        assert_valid("run-event", &e);
    }
}

#[test]
fn a_tool_input_over_result_max_bytes_is_not_inlined() {
    let home = xdg_temp();
    fs::create_dir_all(home.path().join(".config/busfactory")).unwrap();
    fs::write(
        home.path().join(".config/busfactory/config.toml"),
        "[limits]\nresult_max_bytes = 256\n",
    )
    .unwrap();
    let big = "x".repeat(2000);
    let script = home.path().join("big.ron");
    fs::write(
        &script,
        format!(
            r#"[ToolCall(name: "ls", input: {{"path": "{big}"}}), Stop(ToolUse), Text("done")]"#
        ),
    )
    .unwrap();
    let out = command(home.path())
        .args(["run", "--json", "--driver", "explore", "--script"])
        .arg(&script)
        .arg("go")
        .output()
        .unwrap();
    let lines = ndjson(&out);
    let req = lines
        .iter()
        .find(|l| l["type"] == "ToolCallRequested")
        .unwrap();
    assert_eq!(req["call"]["input"]["truncated"], true);
    assert!(!String::from_utf8_lossy(&out.stdout).contains(&big));
    for l in &lines {
        assert!(l.to_string().len() < 1500, "{l}");
    }
}

#[test]
fn driver_commands_validate() {
    let home = xdg_temp();
    let list = busfactory(home.path(), &["driver", "list", "--json"]);
    assert_valid("driver-list", &out_json(&list));
    let show = busfactory(home.path(), &["driver", "show", "explore", "--json"]);
    assert_valid("driver-show", &out_json(&show));
    let validate = busfactory(home.path(), &["driver", "validate", "--json"]);
    assert_valid("driver-validate", &out_json(&validate));

    let drivers = home.path().join("proj/.busfactory/drivers");
    fs::create_dir_all(&drivers).unwrap();
    fs::write(drivers.join("bad.md"), "---\nname: bad\n---\n").unwrap();
    let validate = busfactory(home.path(), &["driver", "validate", "--json"]);
    assert_eq!(validate.status.code(), Some(12));
    assert_valid("driver-validate", &out_json(&validate));
}

#[test]
fn route_validate_and_show_match_their_schemas() {
    let home = xdg_temp();
    let init = busfactory(home.path(), &["init"]);
    assert!(init.status.success(), "{}", stderr(&init));
    let show = busfactory(home.path(), &["route", "show", "fix", "--json"]);
    assert!(show.status.success(), "{}", stderr(&show));
    let v = out_json(&show);
    assert_valid("route-show", &v);
    assert_eq!(v["stops"][1]["driver"], "plan");
    assert_eq!(v["stops"][3]["on_fail"], "retry:2");

    // The four examples carry a gate warning or two, and no errors.
    let ok = busfactory(home.path(), &["route", "validate", "--json"]);
    assert_eq!(ok.status.code(), Some(0), "{}", stderr(&ok));
    let v = out_json(&ok);
    assert_valid("route-validate", &v);
    assert_eq!(v["ok"], true);
    assert!(!v["warnings"].as_array().unwrap().is_empty());

    let dir = home.path().join("proj/.busfactory/routes");
    fs::write(
        dir.join("bad.toml"),
        "[[stop]]\ndriver = \"ghost\"\nprompt = \"x\"\n",
    )
    .unwrap();
    let bad = busfactory(home.path(), &["route", "validate", "bad", "--json"]);
    assert_eq!(bad.status.code(), Some(12));
    let v = out_json(&bad);
    assert_valid("route-validate", &v);
    assert_eq!(v["errors"][0]["stop"], 1);
    assert!(v["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("ghost"));
}

#[test]
fn account_commands_validate() {
    let home = xdg_temp();
    let key = "sk-cli-0123456789abcdef";
    let with_key = |args: &[&str]| {
        command(home.path())
            .env("WORK_KEY", key)
            .args(args)
            .output()
            .unwrap()
    };
    let add = with_key(&[
        "account",
        "add",
        "work",
        "--provider",
        "fake",
        "--env",
        "WORK_KEY",
        "--label",
        "Work",
    ]);
    assert!(add.status.success(), "{}", stderr(&add));
    let list = with_key(&["account", "list", "--json"]);
    assert_valid("account-list", &out_json(&list));
    let test = with_key(&["account", "test", "work", "--json"]);
    assert_valid("account-test", &out_json(&test));
    assert_eq!(out_json(&test)["ok"], true);
    // Without the key: the failure shape, with the error's kind.
    let failed = busfactory(home.path(), &["account", "test", "work", "--json"]);
    assert_eq!(failed.status.code(), Some(4));
    let v = out_json(&failed);
    assert_valid("account-test", &v);
    assert_eq!(v["error"]["kind"], "auth");
    assert!(!String::from_utf8_lossy(&list.stdout).contains(key));
}

#[test]
fn session_commands_validate_after_a_run() {
    let home = xdg_temp();
    let run = busfactory(
        home.path(),
        &[
            "run", "--json", "--driver", "explore", "--topic", "mapping", "hi",
        ],
    );
    assert!(run.status.success(), "{}", stderr(&run));
    let id = ndjson(&run).last().unwrap()["session"]
        .as_str()
        .unwrap()
        .to_owned();

    let list = busfactory(home.path(), &["session", "list", "--json"]);
    let rows = out_json(&list);
    assert_valid("session-list", &rows);
    assert_eq!(rows[0]["id"], id.as_str());
    assert_eq!(rows[0]["topic"], "mapping");
    assert_eq!(rows[0]["runs"], 1);
    assert_eq!(rows[0]["outcome"], "completed");
    assert!(rows[0]["cost_usd"].as_f64().unwrap() >= 0.0);

    let names = busfactory(home.path(), &["session", "list", "--names"]);
    assert_eq!(String::from_utf8_lossy(&names.stdout).trim(), id);

    let show = busfactory(home.path(), &["session", "show", &id, "--json"]);
    let shown = out_json(&show);
    assert_valid("session-show", &shown);
    assert_eq!(shown["runs"][0]["driver"], "explore");

    let log = busfactory(home.path(), &["session", "log", &id, "--json"]);
    let text = String::from_utf8_lossy(&log.stdout).into_owned();
    assert!(text.lines().count() > 3, "{text}");
    for line in text.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        assert_valid("session-log-line", &v);
    }
    assert!(text.contains("\"intent\":\"ShiftStarted\""));

    // A name that is not a session id never becomes a path.
    let bad = busfactory(home.path(), &["session", "show", "../../etc", "--json"]);
    assert_eq!(bad.status.code(), Some(2));
    let missing = busfactory(
        home.path(),
        &["session", "show", "01JC0000000000000000000000"],
    );
    assert_eq!(missing.status.code(), Some(2));
}

#[test]
fn doctor_and_config_show_validate() {
    let home = xdg_temp();
    let doctor = busfactory(home.path(), &["doctor", "--json"]);
    assert_eq!(
        doctor.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&doctor.stdout)
    );
    let v = out_json(&doctor);
    assert_valid("doctor", &v);
    let names: Vec<&str> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for want in [
        "config",
        "credential store",
        "shell sandbox",
        "worktrees",
        "index",
        "xdg dirs",
    ] {
        assert!(names.contains(&want), "{names:?}");
    }
    let by = |n: &str| {
        v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(by("shell sandbox")["detail"], "none");
    // No keychain in a container: the spec's wording; on a desktop it names the keyring.
    let store = by("credential store")["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        store == "unavailable, env/file only" || store.starts_with("keyring ("),
        "{store}"
    );

    let config = busfactory(home.path(), &["config", "show", "--json"]);
    assert_valid("config-show", &out_json(&config));
}
