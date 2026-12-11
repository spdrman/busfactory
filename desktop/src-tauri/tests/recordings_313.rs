//! #313: the recordings the Playwright specs replay in place of Tauri's IPC. They are produced here
//! by the command layer itself (`Host`), and this test fails when the checked in file no longer
//! matches what the host answers. `BF_RECORD=1 cargo test --test recordings_313` rewrites it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use busfactory_bridge::controls::{ControlsDto, Dirs};
use busfactory_bridge::designer::Designer;
use busfactory_core::workflow::durable::{Input, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_desktop_lib::controls::{Answer, Controls};
use busfactory_desktop_lib::host::{Host, Source};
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
        // The timeline's first window (#311), the text behind an event a spec picks, and the
        // replay at its end (#314).
        let rows = self.ask(
            source,
            json!({ "cmd": "rows", "run": run, "offset": 0, "limit": 200, "filter": {
                "attempt_id": null, "agent_id": null, "tool_use_id": null, "kind": null,
                "level": null, "failures": false, "search": "",
            } }),
        );
        for row in rows["reply"]["rows"].as_array().unwrap() {
            let event = &row["event"];
            if event["kind"] == "agent_started" {
                self.ask(
                    source,
                    json!({ "cmd": "transcript", "run": run, "event_id": event["event_id"], "offset": 0 }),
                );
            }
        }
        let end = self.ask(
            source,
            json!({ "cmd": "replay", "run": run, "at": null, "speed": 1 }),
        );
        // Where a step back, a step forward and a jump to a piece of evidence land.
        let total = end["reply"]["replay"]["total"].as_u64().unwrap();
        let found = self.ask(source, json!({ "cmd": "diagnose", "run": run }));
        let mut frames = vec![total.saturating_sub(1), total];
        for s in found["reply"]["diagnostics"]["suggestions"]
            .as_array()
            .unwrap()
        {
            frames.extend(
                s["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|r| r["event"]["position"].as_u64()),
            );
        }
        frames.sort_unstable();
        frames.dedup();
        for at in frames {
            self.ask(
                source,
                json!({ "cmd": "replay", "run": run, "at": at, "speed": 1 }),
            );
        }
        for attempt in delta["attempts"].as_array().unwrap() {
            self.ask(
                source,
                json!({ "cmd": "metrics", "run": run, "attempt_id": attempt["attempt_id"], "agent_id": null }),
            );
        }
        for node in delta["nodes"].as_array().unwrap() {
            let (attempt, agent) = (&node["attempt_id"], &node["agent_id"]);
            self.ask(
                source,
                json!({ "cmd": "metrics", "run": run, "attempt_id": attempt, "agent_id": agent }),
            );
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

/// One step as the designer sends a new one.
fn step(prompt: &str) -> Value {
    json!({
        "origin": null, "id": null, "agent": "general", "prompt": prompt, "model": null,
        "gate": null, "retries": 0, "runtime": "busfactory", "mode": "busfactory_managed",
        "parent": null, "requires": [], "isolation": "none", "attach_to": null, "output": "summary",
        "position": null,
    })
}

fn draft(steps: Vec<Value>, approvals: Value) -> Value {
    json!({
        "description": "", "revision": null, "steps": steps, "routes": [], "limits": null,
        "approvals": approvals,
    })
}

/// The designer's side of authoring one workflow: new, name it, edit it, add a step, write it and
/// open it again. The requests are the ones the UI sends (`workspaces/workflow`), so a change to
/// what it sends shows up as a miss in the spec.
fn authoring(root: &Path, project: &Path) -> Value {
    let designer = Designer::new(Some(project.to_path_buf()), root.join("config"));
    let mut out = Vec::new();
    let mut saved = false;
    let mut ask = |command: Value| {
        let request = json!({ "schema_version": 1, "command": command }).to_string();
        let response: Value = serde_json::from_str(&designer.handle_json(&request)).unwrap();
        assert_eq!(response["status"], "ok", "{command}: {response}");
        out.push(json!({ "command": command, "saved": saved, "response": response }));
        saved |= command["op"] == "save";
        response["reply"].clone()
    };
    let at = |name: &str| json!({ "scope": "project", "name": name });
    let check = |name: &str, from: Value, draft: &Value| json!({ "op": "check", "to": at(name), "from": from, "draft": draft });

    ask(json!({ "op": "list" }));
    let new = draft(vec![step("{{input}}")], json!([]));
    ask(check("new-workflow", Value::Null, &new));
    ask(check("e2e-review", Value::Null, &new));
    let edited = draft(vec![step("Review {{input}}")], json!([]));
    ask(check("e2e-review", Value::Null, &edited));
    let two = draft(vec![step("Review {{input}}"), step("{{input}}")], json!([]));
    let checked = ask(check("e2e-review", Value::Null, &two));
    assert_eq!(checked["check"]["errors"], json!([]), "{checked}");
    ask(json!({
        "op": "save", "to": at("e2e-review"), "from": null, "draft": two,
        "expected": null,
    }));
    let opened = ask(json!({ "op": "open", "from": at("e2e-review") }));
    ask(check("e2e-review", at("e2e-review"), &opened["draft"]));
    ask(json!({ "op": "list" }));
    Value::Array(out)
}

/// The exit gate's workflow (exit-gate-313.spec.ts): new, name it, write the prompt, hold shell
/// for a person's yes, write the file.
fn authoring_held(root: &Path, project: &Path) -> Value {
    let designer = Designer::new(Some(project.to_path_buf()), root.join("config"));
    let mut out = Vec::new();
    let mut saved = false;
    let mut ask = |command: Value| {
        let request = json!({ "schema_version": 1, "command": command }).to_string();
        let response: Value = serde_json::from_str(&designer.handle_json(&request)).unwrap();
        assert_eq!(response["status"], "ok", "{command}: {response}");
        out.push(json!({ "command": command, "saved": saved, "response": response }));
        saved |= command["op"] == "save";
        response["reply"].clone()
    };
    let at = json!({ "scope": "project", "name": "e2e-gate" });
    let check = |name: &str, draft: &Value| json!({ "op": "check", "to": { "scope": "project", "name": name }, "from": null, "draft": draft });
    ask(json!({ "op": "list" }));
    let new = draft(vec![step("{{input}}")], json!([]));
    ask(check("new-workflow", &new));
    ask(check("e2e-gate", &new));
    let prompted = draft(vec![step("Ship {{input}}")], json!([]));
    ask(check("e2e-gate", &prompted));
    let held = draft(vec![step("Ship {{input}}")], json!(["shell"]));
    ask(check("e2e-gate", &held));
    ask(json!({ "op": "save", "to": at, "from": null, "draft": held, "expected": null }));
    let opened = ask(json!({ "op": "open", "from": at }));
    ask(json!({ "op": "check", "to": at, "from": at, "draft": opened["draft"] }));
    ask(json!({ "op": "list" }));
    Value::Array(out)
}

/// A journal for the saved workflow `name`, advanced once, as `busfactory` would leave it.
fn journal(dirs: &Dirs, name: &str) -> Run {
    let source = fs::read_to_string(
        dirs.project
            .join(".busfactory/workflows")
            .join(format!("{name}.toml")),
    )
    .unwrap();
    let wf = busfactory_core::workflow::Workflow::parse(name, &source).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let agents = busfactory_core::agent::discover::discover(None, empty.path(), None, &[], &[])
        .unwrap()
        .agents;
    let plan = busfactory_core::workflow::compile::compile(
        &wf,
        &source,
        &agents,
        &busfactory_core::Redactor::new(),
    )
    .unwrap();
    let mut run = Run::create(&dirs.runs, &plan).unwrap();
    // The host names each step's account before it can be started or held.
    let keys: Vec<String> = run.scheduler().steps().map(|(k, _)| k.to_owned()).collect();
    for step in keys {
        run.apply(Input::SetAccount {
            step,
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
    run.apply(Input::Advance).unwrap();
    fs::write(
        dirs.runs.join(run.run_id().to_string()).join("input.txt"),
        "task",
    )
    .unwrap();
    run
}

fn until(controls: &Controls, what: impl Fn(&ControlsDto) -> bool) -> ControlsDto {
    let start = Instant::now();
    loop {
        let view = controls.overview();
        if what(&view) {
            return view;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{view:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the Providers workspace is told while a person starts a run, approves its held step,
/// starts a second one and cancels it. The command layer is the host's own (`Controls`); the
/// `busfactory` it starts is a stand-in that only claims the journal this test writes for it.
fn controlling(root: &Path, project: &Path) -> Value {
    let dirs = Dirs {
        extensions: root.join("data/extensions"),
        policy: root.join("config/extension-policy.toml"),
        config: root.join("config"),
        project: project.to_path_buf(),
        runs: root.join("state/workflow-runs"),
        worktrees: root.join("cache/worktrees"),
    };
    // `claim` names the journal the next start is "running"; `stay` keeps the process alive.
    let (claim, stay) = (root.join("claim"), root.join("stay"));
    let cli = root.join("busfactory");
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\n[ -f '{claim}' ] && printf %s $$ > \"$(cat '{claim}')/pid\" && rm '{claim}'\nif [ -f '{stay}' ]; then trap 'exit 130' TERM; sleep 30 & wait; fi\n",
            claim = claim.display(),
            stay = stay.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    let controls = Controls::new(dirs.clone(), Ok(cli), root.join("logs"));
    let dir = |id: &str| dirs.runs.join(id).display().to_string();
    let idle = |v: &ControlsDto| v.launches.iter().all(|l| !l.running);
    let mut calls = Vec::new();
    let mut views = vec![controls.overview()];
    let mut call = |cmd: &str, args: Value, view: ControlsDto| {
        calls.push(json!({ "cmd": cmd, "args": args }));
        views.push(view);
    };

    // Start: the run stops, held for the approval the workflow asks for.
    let first = journal(&dirs, "e2e-gate").run_id().to_string();
    fs::write(&claim, dir(&first)).unwrap();
    controls.start("e2e-gate", "the release").unwrap();
    let held = until(&controls, idle);
    let step = held.runs[0].steps[0].clone();
    let holds: Vec<String> = step.holds.iter().map(|h| h.id.clone()).collect();
    assert!(!holds.is_empty(), "{held:?}");
    call(
        "workflow_start",
        json!({ "workflow": "e2e-gate", "task": "the release" }),
        held,
    );

    // Approve: the step runs and the run completes.
    let answer = Answer::Approve {
        step: step.key.clone(),
        holds: holds.clone(),
    };
    controls.resume(&first, Some(answer)).unwrap();
    until(&controls, idle);
    let mut run = Run::open(&dirs.runs, first.parse().unwrap()).unwrap();
    run.apply(Input::Approve {
        step: step.key.clone(),
        by: "you".into(),
    })
    .unwrap();
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        step: step.key.clone(),
        outcome: Outcome::Completed {
            artifact_valid: true,
        },
    })
    .unwrap();
    run.apply(Input::Advance).unwrap();
    drop(run);
    call(
        "workflow_resume",
        json!({ "run": first, "answer": { "kind": "approve", "step": step.key, "holds": holds } }),
        controls.overview(),
    );

    // A second run, still going. The test holds its journal, as the real process would.
    let mut live = journal(&dirs, "e2e-review");
    let second = live.run_id().to_string();
    fs::write(&claim, dir(&second)).unwrap();
    fs::write(&stay, "").unwrap();
    controls.start("e2e-review", "the diff").unwrap();
    let going = until(&controls, |v| v.runs.iter().any(|r| r.ours));
    call(
        "workflow_start",
        json!({ "workflow": "e2e-review", "task": "the diff" }),
        going,
    );

    controls.cancel(&second).unwrap();
    live.apply(Input::Cancel { by: "you".into() }).unwrap();
    drop(live);
    let cancelled = until(&controls, idle);
    call("run_cancel", json!({ "run": second }), cancelled);

    let providers = busfactory_bridge::controls::providers(&dirs);
    let text = json!({ "providers": providers, "views": views, "calls": calls }).to_string();
    // uuid v7 run ids change every time; the recording keeps fixed ones.
    serde_json::from_str(
        &text
            .replace(&first, "01900000-0000-7000-8000-000000000001")
            .replace(&second, "01900000-0000-7000-8000-000000000002"),
    )
    .unwrap()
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
        trace("15-killed-midrun").replace("\"status\":\"interrupted\"", "\"status\":\"cancelled\""),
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
    first.ask(
        Source::Runs,
        json!({ "cmd": "compare", "a": "run-delegation", "b": "run-denied" }),
    );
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
    let project = root.join("project");
    fs::create_dir_all(project.join(".busfactory")).unwrap();
    let designer = authoring(root, &project);
    let held = authoring_held(root, &project);
    let controls = controlling(root, &project);
    let text = json!({
        "replay": replay, "stages": stages, "designer": designer, "held": held,
        "controls": controls,
    })
    .to_string();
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
