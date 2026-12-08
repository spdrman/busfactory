//! #313: the recordings the Playwright specs replay in place of Tauri's IPC. They are produced here
//! by the command layer itself (`Host`), and this test fails when the checked in file no longer
//! matches what the host answers. `BF_RECORD=1 cargo test --test recordings_313` rewrites it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aibus_desktop_lib::host::{Host, Source};
use serde_json::{json, Value};

/// The replay's run name holds the process id.
const REPLAY: &str = "fixture-07-deleg-0-1";
/// How many events of `run-live` each stage after the first adds up to.
const LIVE: [usize; 3] = [8, 18, 29];

fn trace(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code/traces-284")
        .join(name)
        .join("events.jsonl");
    fs::read_to_string(path).unwrap()
}

struct Stage<'a> {
    host: &'a Host,
    out: Vec<Value>,
}

impl Stage<'_> {
    /// Asks the host and keeps the exchange. `limit` is not part of the key: the replay ignores it.
    fn ask(&mut self, source: Source, command: Value) -> Value {
        let request = json!({ "schema_version": 1, "command": command }).to_string();
        let response: Value = serde_json::from_str(&self.host.answer(source, &request)).unwrap();
        assert_eq!(response["status"], "ok", "{command}: {response}");
        let source = match source {
            Source::Runs => "runs",
            Source::Fixture => "fixture",
        };
        self.out
            .push(json!({ "source": source, "command": command, "response": response }));
        response
    }

    /// Everything the UI can ask about `run`: the graph and events from the start and from every
    /// cursor it can be holding, and each node's edge and tools. Returns the head cursor.
    fn run(&mut self, source: Source, run: &str, cursors: &[Value]) -> Value {
        let graph = self.ask(source, json!({ "cmd": "graph", "run": run, "after": null }));
        let delta = &graph["reply"]["delta"];
        assert_eq!(delta["more"], false);
        let head = delta["next"].clone();
        self.ask(
            source,
            json!({ "cmd": "events", "run": run, "after": null }),
        );
        for after in cursors.iter().chain([&head]) {
            self.ask(
                source,
                json!({ "cmd": "graph", "run": run, "after": after }),
            );
            self.ask(
                source,
                json!({ "cmd": "events", "run": run, "after": after }),
            );
        }
        for node in delta["nodes"].as_array().unwrap() {
            let (attempt, agent) = (&node["attempt_id"], &node["agent_id"]);
            if !node["level"].is_null() {
                self.ask(
                    source,
                    json!({ "cmd": "edge", "run": run, "attempt_id": attempt, "child": agent }),
                );
            }
            if node["tools"] != 0 {
                self.ask(
                    source,
                    json!({ "cmd": "agent_tools", "run": run, "attempt_id": attempt, "agent_id": agent, "offset": 0 }),
                );
            }
        }
        head
    }
}

fn record(root: &Path) -> Value {
    let runs = root.join("runs");
    let put = |name: &str, events: String| {
        fs::create_dir_all(runs.join(name)).unwrap();
        fs::write(runs.join(name).join("events.jsonl"), events).unwrap();
    };
    let live = trace("07-deleg");
    let prefix = |n: usize| live.split_inclusive('\n').take(n).collect::<String>();
    put("run-delegation", trace("11-foreground.hooks"));
    put("run-denied", trace("09-denied"));
    // No capture ends in a cancel, so this one is the killed run with its end status reworded.
    put(
        "run-cancelled",
        trace("15-killed-midrun")
            .replace("\"status\":\"interrupted\"", "\"status\":\"cancelled\""),
    );
    put("run-live", prefix(LIVE[0]));

    let host = Host::new(runs.clone(), root.join("fixture"));
    let mut replay = host.start_fixture(Duration::ZERO).unwrap();
    let real = std::mem::replace(&mut replay.run, REPLAY.to_owned());

    let mut stages = Vec::new();
    let mut first = Stage {
        host: &host,
        out: Vec::new(),
    };
    // The replay is written by a thread; wait for all of it.
    let all =
        json!({ "schema_version": 1, "command": { "cmd": "graph", "run": real } }).to_string();
    for tries in 0.. {
        let v: Value = serde_json::from_str(&host.answer(Source::Fixture, &all)).unwrap();
        if v["reply"]["delta"]["events"] == 29 {
            break;
        }
        assert!(tries < 500, "the replay never finished: {v}");
        std::thread::sleep(Duration::from_millis(10));
    }
    first.run(Source::Fixture, &real, &[]);
    first.ask(Source::Runs, json!({ "cmd": "list_runs" }));
    for name in ["run-delegation", "run-denied", "run-cancelled"] {
        first.run(Source::Runs, name, &[]);
    }
    let mut cursors = vec![first.run(Source::Runs, "run-live", &[])];
    stages.push(first.out);
    for n in &LIVE[1..] {
        put("run-live", prefix(*n));
        let mut stage = Stage {
            host: &host,
            out: Vec::new(),
        };
        stage.ask(Source::Runs, json!({ "cmd": "list_runs" }));
        let head = stage.run(Source::Runs, "run-live", &cursors);
        cursors.push(head);
        stages.push(stage.out);
    }
    let text = json!({ "replay": replay, "stages": stages }).to_string();
    serde_json::from_str(&text.replace(&real, REPLAY)).unwrap()
}

#[test]
fn the_checked_in_recordings_are_what_the_host_answers_313() {
    let root = tempfile::tempdir().unwrap();
    let now = record(root.path());
    let file: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../e2e/recordings/session.json");
    if std::env::var_os("BF_RECORD").is_some() {
        let text = serde_json::to_string_pretty(&now).unwrap() + "\n";
        fs::write(&file, text).unwrap();
        return;
    }
    let kept: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert!(
        kept == now,
        "desktop/e2e/recordings/session.json drifted from the host: rerun with BF_RECORD=1"
    );
}
