//! #309: the designer's commands over a real project directory.

use std::fs;
use std::path::Path;

use aibus_bridge::designer::Designer;
use serde_json::{json, Value};

const FILE: &str = r#"# Keep me.
name = "fix"
description = "Diagnose and fix"

[[step]]
agent = "explore"
prompt = "Diagnose: {{input}}"

[[step]]
agent = "general"
prompt = "Fix: {{prev.summary}}"
"#;

struct Box_ {
    _root: tempfile::TempDir,
    project: std::path::PathBuf,
    designer: Designer,
}

fn setup() -> Box_ {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("demo");
    fs::create_dir_all(project.join(".aibus/workflows")).unwrap();
    fs::write(project.join(".aibus/workflows/fix.toml"), FILE).unwrap();
    let designer = Designer::new(Some(project.clone()), root.path().join("config"));
    Box_ {
        _root: root,
        project,
        designer,
    }
}

fn ask(b: &Box_, command: Value) -> Value {
    let request = json!({ "schema_version": 1, "command": command }).to_string();
    let text = b.designer.handle_json(&request);
    assert!(
        !text.contains(b.project.parent().unwrap().to_str().unwrap()),
        "a path crossed to the UI: {text}"
    );
    serde_json::from_str(&text).unwrap()
}

fn reply(b: &Box_, command: Value) -> Value {
    let v = ask(b, command);
    assert_eq!(v["status"], "ok", "{v}");
    v["reply"].clone()
}

fn fix() -> Value {
    json!({ "scope": "project", "name": "fix" })
}

fn opened(b: &Box_) -> Value {
    reply(b, json!({ "op": "open", "from": fix() }))["draft"].clone()
}

#[test]
fn it_lists_and_opens_what_is_there_with_the_validators_findings_309() {
    let b = setup();
    let list = reply(&b, json!({ "op": "list" }));
    assert_eq!(list["project"], "demo");
    assert_eq!(list["workflows"][0]["at"], fix());
    assert!(list["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "explore"));
    let open = reply(&b, json!({ "op": "open", "from": fix() }));
    assert_eq!(open["draft"]["steps"][1]["agent"], "general");
    assert_eq!(open["check"]["errors"], json!([]));
    assert_eq!(open["check"]["runnable_now"], true);
    assert_eq!(open["check"]["steps"][0]["key"], "explore");
}

#[test]
fn a_check_shows_the_diff_and_writes_nothing_then_save_writes_exactly_it_309() {
    let b = setup();
    let path = b.project.join(".aibus/workflows/fix.toml");
    let mut draft = opened(&b);
    draft["steps"][1]["model"] = json!("opus");
    let check = reply(
        &b,
        json!({ "op": "check", "to": fix(), "from": fix(), "draft": draft }),
    );
    let changed: Vec<&Value> = check["diff"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["change"] != "same")
        .collect();
    assert_eq!(
        changed,
        [&json!({ "change": "added", "text": "model = \"opus\"" })]
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), FILE);

    let save = json!({ "op": "save", "to": fix(), "from": fix(), "draft": draft,
        "expected": check["current"], "allow_gates": false });
    reply(&b, save.clone());
    let now = fs::read_to_string(&path).unwrap();
    let shown: Vec<&str> = check["diff"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["change"] != "removed")
        .map(|l| l["text"].as_str().unwrap())
        .collect();
    assert_eq!(now.lines().collect::<Vec<_>>(), shown);
    assert!(now.starts_with("# Keep me.\n"));
    // The same save again is against a revision that is no longer the file's.
    let v = ask(&b, save);
    assert_eq!(v["status"], "error");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed on disk"),
        "{v}"
    );
}

#[test]
fn problems_and_plan_only_steps_come_from_the_rust_validator_and_compiler_309() {
    let b = setup();
    let mut draft = opened(&b);
    draft["routes"] = json!([
        { "origin": null, "from": "explore", "to": "general", "when": "", "max_iterations": null },
        { "origin": null, "from": "general", "to": "explore", "when": "", "max_iterations": null },
    ]);
    draft["steps"][1]["prompt"] = json!("Fix it");
    let check = reply(
        &b,
        json!({ "op": "check", "to": fix(), "from": fix(), "draft": draft }),
    );
    let errors = check["check"]["errors"].to_string();
    assert!(
        errors.contains("max_iterations"),
        "a cycle is refused: {errors}"
    );

    let mut draft = opened(&b);
    draft["steps"][0]["runtime"] = json!("cli.codex");
    draft["steps"][1]["agent"] = json!("nobody");
    let check = reply(
        &b,
        json!({ "op": "check", "to": fix(), "from": fix(), "draft": draft }),
    );
    assert!(check["check"]["errors"]
        .to_string()
        .contains("no agent named `nobody`"));
    assert_eq!(check["check"]["runnable_now"], false);
    assert_eq!(
        check["check"]["steps"][0]["plan_only"],
        json!(["a runtime other than aibus"])
    );
    let v = ask(
        &b,
        json!({ "op": "save", "to": fix(), "from": fix(), "draft": draft,
        "expected": check["current"], "allow_gates": false }),
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("does not validate"),
        "{v}"
    );
}

#[test]
fn a_new_or_changed_gate_is_refused_whatever_the_page_sends() {
    let b = setup();
    let path = b.project.join(".aibus/workflows/fix.toml");
    let gated = FILE.replacen(
        "prompt = \"Diagnose: {{input}}\"\n",
        "prompt = \"Diagnose: {{input}}\"\ngate = \"make lint\"\n",
        1,
    );
    let copy = json!({ "scope": "project", "name": "copy" });
    // A new gate, a changed one, the same one on a second step, and one carried to another file.
    let cases: [(&str, &str, Option<&str>, Value); 4] = [
        (FILE, "new", Some("make test"), fix()),
        (&gated, "changed", Some("rm -r ~/x"), fix()),
        (&gated, "second", Some("make lint"), fix()),
        (&gated, "copied", None, copy),
    ];
    for (file, what, gate, to) in cases {
        fs::write(&path, file).unwrap();
        let mut draft = opened(&b);
        let step = usize::from(what != "changed");
        if let Some(gate) = gate {
            draft["steps"][step]["gate"] = json!(gate);
        }
        let check = reply(
            &b,
            json!({ "op": "check", "to": to, "from": fix(), "draft": draft }),
        );
        assert_eq!(check["new_gates"].as_array().unwrap().len(), 1, "{what}");
        let v = ask(
            &b,
            json!({ "op": "save", "to": to, "from": fix(), "draft": draft,
                "expected": check["current"], "allow_gates": true }),
        );
        assert_eq!(v["status"], "error", "{what}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("busfactory workflow install") && message.contains("--allow gates"),
            "{what}: {message}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), file, "{what}");
        assert!(!b.project.join(".aibus/workflows/copy.toml").exists());
    }
}

#[test]
fn a_gate_that_was_already_there_survives_a_save() {
    let b = setup();
    let path = b.project.join(".aibus/workflows/fix.toml");
    fs::write(&path, format!("{FILE}gate = \"make test\"\n")).unwrap();
    let mut draft = opened(&b);
    draft["steps"][1]["model"] = json!("opus");
    let check = reply(
        &b,
        json!({ "op": "check", "to": fix(), "from": fix(), "draft": draft }),
    );
    assert_eq!(check["new_gates"], json!([]));
    reply(
        &b,
        json!({ "op": "save", "to": fix(), "from": fix(), "draft": draft,
            "expected": check["current"], "allow_gates": false }),
    );
    let now = fs::read_to_string(&path).unwrap();
    assert!(now.contains("gate = \"make test\""), "{now}");
    assert!(now.contains("model = \"opus\""), "{now}");
}

#[test]
fn a_credential_is_never_written_309() {
    let b = setup();
    let mut draft = opened(&b);
    draft["steps"][0]["prompt"] = json!(format!("use sk-ant-api03-{}", "a1B2".repeat(24)));
    let v = ask(
        &b,
        json!({ "op": "save", "to": fix(), "from": fix(), "draft": draft,
        "expected": null, "allow_gates": false }),
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("credential"),
        "{v}"
    );
}

#[test]
fn names_are_never_paths_309() {
    let b = setup();
    for name in ["../fix", "/etc/passwd", "a/b", ""] {
        let at = json!({ "scope": "project", "name": name });
        assert_eq!(
            ask(&b, json!({ "op": "open", "from": at }))["status"],
            "error"
        );
        assert_eq!(
            ask(
                &b,
                json!({ "op": "check", "to": at, "from": null, "draft": opened(&b) })
            )["status"],
            "error"
        );
    }
    let none = Designer::new(None, b.project.join("nowhere"));
    let v = none.handle_json(
        &json!({ "schema_version": 1, "command": { "op": "open", "from": fix() } }).to_string(),
    );
    assert!(v.contains("no project here"), "{v}");
}

#[test]
fn a_bundle_goes_out_and_comes_back_without_replacing_anything_309() {
    let b = setup();
    let out = reply(&b, json!({ "op": "export", "from": fix() }));
    assert_eq!(out["file"], ".aibus/exports/fix.aibus");
    let bytes = fs::read(b.project.join(".aibus/exports/fix.aibus")).unwrap();

    let back = json!({ "op": "import", "scope": "user", "bytes": bytes });
    assert_eq!(reply(&b, back.clone())["files"], json!(["fix.toml"]));
    let user = b
        .project
        .parent()
        .unwrap()
        .join("config/workflows/fix.toml");
    assert_eq!(fs::read_to_string(Path::new(&user)).unwrap(), FILE);
    assert_eq!(ask(&b, back)["status"], "error");
}
