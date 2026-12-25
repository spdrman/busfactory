//! #310: the commands the webview gets, and what crosses to it.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use busfactory_desktop_lib::host::{Host, Source};
use serde_json::{json, Value};

fn here(p: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).unwrap()
}

fn ask(host: &Host, source: Source, command: Value) -> Value {
    let request = json!({ "schema_version": 1, "command": command }).to_string();
    serde_json::from_str(&host.answer(source, &request)).unwrap()
}

/// A replay with every event written, and the host it is in.
fn replayed(root: &Path) -> (Host, String) {
    let host = Host::new(root.join("runs"), root.join("fixture"));
    let replay = host.start_fixture(Duration::ZERO).unwrap();
    assert!(replay.label.contains("not a live run"));
    for _ in 0..500 {
        let v = ask(
            &host,
            Source::Fixture,
            json!({ "cmd": "graph", "run": replay.run }),
        );
        if v["reply"]["delta"]["events"] == 29 {
            return (host, replay.run);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the replay never finished");
}

#[test]
fn the_graph_the_trace_and_the_permissions_name_the_same_commands_310() {
    let permissions: Value = serde_json::from_str(&here("capabilities/default.json")).unwrap();
    // Every permission is a command build.rs declares and the handler list registers, so a later
    // command is added in all three places or none.
    let granted: Vec<String> = permissions["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            p.as_str()
                .unwrap()
                .strip_prefix("allow-")
                .unwrap()
                .replace('-', "_")
        })
        .collect();
    assert!(granted.contains(&"bridge".to_owned()));
    let build = here("build.rs");
    let handler = here("src/commands/mod.rs");
    for command in &granted {
        assert!(build.contains(&format!("\"{command}\"")), "{command}");
        assert!(handler.contains(&format!("::{command}")), "{command}");
    }
    let listed = handler.split("generate_handler![").nth(1).unwrap();
    let listed = listed.split(']').next().unwrap();
    let listed = listed.split(',').filter(|c| !c.trim().is_empty()).count();
    assert_eq!(listed, granted.len());
    assert!(!here("Cargo.toml").contains("tauri-plugin"));
}

#[test]
fn the_fixture_replays_through_the_bridge_and_never_shows_up_as_a_recorded_run_310() {
    let root = tempfile::tempdir().unwrap();
    let (host, run) = replayed(root.path());
    let v = ask(
        &host,
        Source::Fixture,
        json!({ "cmd": "graph", "run": run }),
    );
    assert_eq!(v["reply"]["delta"]["nodes"].as_array().unwrap().len(), 3);
    let v = ask(&host, Source::Runs, json!({ "cmd": "list_runs" }));
    assert_eq!(v["reply"]["runs"], json!([]));
    // A second replay is a new run, so an old cursor can't be applied to it by accident.
    assert_ne!(host.start_fixture(Duration::ZERO).unwrap().run, run);
}

/// Condition 7's check is over the DTO types, not over one fixture's last snapshot: every field
/// of every binding, so a new DTO field with a credential's or a payload's name fails here.
#[test]
fn no_bridge_dto_has_a_field_for_a_credential_a_payload_or_a_path_310() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/busfactory-bridge/bindings");
    let mut fields = BTreeSet::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        // The designer's drafts are the person's own route file, which the UI edits (#309): a
        // stop has a prompt and an output kind. Nothing recorded from a run uses these types.
        if entry.file_name().to_string_lossy().starts_with("Draft") {
            continue;
        }
        let text = fs::read_to_string(entry.path()).unwrap();
        let code: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with(['/', '*']))
            .collect::<Vec<_>>()
            .join("\n");
        let mut word = String::new();
        for c in code.chars() {
            if c.is_ascii_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                if c == ':' && !word.is_empty() {
                    fields.insert(word.clone());
                }
                word.clear();
            }
        }
    }
    for known in ["event_id", "driver_id", "tool_use_id", "sources"] {
        assert!(
            fields.contains(known),
            "the scan missed {known}: {fields:?}"
        );
    }
    for f in &fields {
        for bad in [
            "secret",
            "password",
            "credential",
            "cookie",
            "oauth",
            "bearer",
            "api_key",
            "apikey",
            "access_token",
            "refresh_token",
            "authorization",
            "payload",
            "prompt",
            "input",
            "output",
            "path",
            "env",
            "argv",
            "data",
            "raw",
        ] {
            assert!(
                f != bad && !f.ends_with(&format!("_{bad}")),
                "bridge DTO field {f} looks like {bad}"
            );
        }
    }
}

#[test]
fn no_reply_for_the_fixture_carries_a_credential_a_raw_line_or_a_path_310() {
    let root = tempfile::tempdir().unwrap();
    let (host, run) = replayed(root.path());
    let graph = ask(
        &host,
        Source::Fixture,
        json!({ "cmd": "graph", "run": run }),
    );
    let mut wire = graph.to_string();
    wire += &ask(
        &host,
        Source::Fixture,
        json!({ "cmd": "events", "run": run, "limit": 500 }),
    )
    .to_string();
    for n in graph["reply"]["delta"]["nodes"].as_array().unwrap() {
        wire += &ask(
            &host,
            Source::Fixture,
            json!({ "cmd": "driver_tools", "run": run, "attempt_id": n["attempt_id"],
                    "driver_id": n["driver_id"], "offset": 0 }),
        )
        .to_string();
    }
    let wire = wire.to_lowercase();
    for needle in [
        "access_token",
        "refresh_token",
        "api_key",
        "sk-ant",
        "password",
        "oauth",
        "bearer",
        "cookie",
        "authorization",
        "/opt/homebrew",
        "/spike/work",
        "use the driver tool",
        root.path().to_str().unwrap(),
    ] {
        assert!(
            !wire.contains(&needle.to_lowercase()),
            "{needle} appears in the IPC payload"
        );
    }
}
