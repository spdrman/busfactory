use std::collections::{BTreeMap, BTreeSet};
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
fn the_permissions_the_build_the_handlers_and_the_webview_name_the_same_commands_310() {
    let split = |text: &str| -> Vec<String> {
        let mut depth = 0i32;
        let mut items = vec![];
        let mut current = String::new();
        for c in text.chars() {
            match c {
                '<' | '(' | '{' | '[' => depth += 1,
                '>' | ')' | '}' | ']' => depth -= 1,
                _ => {}
            }
            if c == ',' && depth == 0 {
                items.push(std::mem::take(&mut current));
            } else {
                current.push(c);
            }
        }
        items.push(current);
        items
            .into_iter()
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let words = |text: &str, from: &str| -> Vec<String> {
        split(text.split(from).nth(1).unwrap().split(']').next().unwrap())
    };

    let permissions: Value = serde_json::from_str(&here("capabilities/default.json")).unwrap();
    let granted: BTreeSet<String> = permissions["permissions"]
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

    let declared: BTreeSet<String> = words(&here("build.rs"), ".commands(&[")
        .iter()
        .map(|c| c.trim_matches('"').to_owned())
        .collect();

    let handled: BTreeSet<String> = words(&here("src/commands/mod.rs"), "generate_handler![")
        .iter()
        .map(|c| c.rsplit("::").next().unwrap().to_owned())
        .collect();

    let documented: BTreeSet<String> = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/desktop/SECURITY-317.md"),
    )
    .unwrap()
    .split("| Command | The webview sends")
    .nth(1)
    .unwrap()
    .lines()
    .skip(2)
    .take_while(|line| line.starts_with("| `"))
    .flat_map(|line| {
        let cell = line.split('|').nth(1).unwrap().to_owned();
        cell.split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    })
    .collect();

    let mut defined: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands")).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        for attribute in text.split("#[tauri::command").skip(1) {
            let signature = attribute.split("fn ").nth(1).unwrap();
            let (name, rest) = signature.split_once('(').unwrap();
            let mut depth = 1;
            let mut end = 0;
            for (at, c) in rest.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = at;
                    break;
                }
            }
            let arguments = split(&rest[..end])
                .into_iter()
                .filter(|parameter| !parameter.contains("State<"))
                .map(|parameter| {
                    let mut camel = String::new();
                    let mut upper = false;
                    for c in parameter.split(':').next().unwrap().trim().chars() {
                        if c == '_' {
                            upper = true;
                        } else if upper {
                            camel.extend(c.to_uppercase());
                            upper = false;
                        } else {
                            camel.push(c);
                        }
                    }
                    camel
                })
                .collect();
            defined.insert(name.to_owned(), arguments);
        }
    }

    let mut invoked: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../src")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                folders.push(path);
            } else if (name.ends_with(".ts") || name.ends_with(".tsx")) && !name.contains(".test.")
            {
                let text = fs::read_to_string(&path).unwrap();
                for piece in text.split("invoke").skip(1) {
                    let call = match piece.strip_prefix('<') {
                        Some(generic) => generic.split_once(">(").map(|(_, rest)| rest),
                        None => piece.strip_prefix('('),
                    };
                    if let Some(literal) = call.and_then(|c| c.trim_start().strip_prefix('"')) {
                        let (command, after) = literal.split_once('"').unwrap();
                        let keys = match after.trim_start().strip_prefix(',') {
                            Some(object) => {
                                let object = object.trim_start().strip_prefix('{').unwrap();
                                let mut depth = 1;
                                let mut end = 0;
                                for (at, c) in object.char_indices() {
                                    match c {
                                        '{' => depth += 1,
                                        '}' => depth -= 1,
                                        _ => {}
                                    }
                                    if depth == 0 {
                                        end = at;
                                        break;
                                    }
                                }
                                split(&object[..end])
                                    .into_iter()
                                    .map(|key| key.split(':').next().unwrap().trim().to_owned())
                                    .collect()
                            }
                            None => BTreeSet::new(),
                        };
                        invoked.insert(command.to_owned(), keys);
                    }
                }
            }
        }
    }

    assert!(granted.contains("bridge"), "{granted:?}");
    assert!(
        granted.iter().all(|command| !command.starts_with("run_")),
        "a journey is not a run: {granted:?}"
    );
    assert_eq!(
        granted, declared,
        "capabilities/default.json against build.rs"
    );
    assert_eq!(
        granted, handled,
        "capabilities/default.json against commands/mod.rs"
    );
    assert_eq!(
        granted, documented,
        "capabilities/default.json against SECURITY-317.md"
    );
    assert_eq!(
        defined, invoked,
        "the commands and their argument names against what the webview invokes"
    );
    assert_eq!(
        granted,
        defined.keys().cloned().collect::<BTreeSet<_>>(),
        "capabilities/default.json against #[tauri::command] functions"
    );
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
    assert_ne!(host.start_fixture(Duration::ZERO).unwrap().run, run);
}

#[test]
fn no_bridge_dto_has_a_field_for_a_credential_a_payload_or_a_path_310() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/busfactory-bridge/bindings");
    let mut fields = BTreeSet::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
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
    let recording = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/claude-code/spike-281/07-deleg.hooks.jsonl"),
    )
    .unwrap()
    .to_lowercase();
    assert!(
        recording.contains("use the agent tool"),
        "the text this test looks for is not in the recording it guards"
    );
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
        "use the agent tool",
        root.path().to_str().unwrap(),
    ] {
        assert!(
            !wire.contains(&needle.to_lowercase()),
            "{needle} appears in the IPC payload"
        );
    }
}
