//! #480 (J10): `workflow_run` over MCP hands a workflow to the scheduler, `run_status` reports its steps,
//! `workflow_resume` carries a stopped run on, and the caps and the person's yes stay where they were.
//! The child is a stand-in for `busfactory` that records how it was started and keeps a pid in the
//! run's journal directory, the way a scheduled run does (#312); the journals are written with the
//! scheduler's own durable API. The real binary is exercised in `crates/busfactory/tests/workflow_run_480.rs`.
#![cfg(unix)]

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{Input, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use busfactory_mcp::{Caps, RunConfig, Server};
use busfactory_testkit::Xdg;
use serde_json::{json, Value};

const FAN_OUT: &str = include_str!("../../../fixtures/workflows/graph/fan-out.toml");
const REVIEW: &str = include_str!("../../../fixtures/workflows/graph/repo-review.toml");
const CHAIN: &str = "description = \"Plan, then build\"\n\n\
    [[step]]\nagent = \"plan\"\nprompt = \"Plan this: {{input}}\"\n\n\
    [[step]]\nagent = \"general\"\nprompt = \"Build it: {{prev.summary}}\"\n";
const OPENROUTER: &str = "description = \"One step on openrouter\"\n\n\
    [[step]]\nagent = \"plan\"\nruntime = \"openrouter\"\nprompt = \"Plan this: {{input}}\"\n";

struct Rig {
    server: Server,
    home: Xdg,
    fake_dir: PathBuf,
    rt: tokio::runtime::Runtime,
}

/// A server with the run flag, the three workflows above (and the one it is asked for), and a child
/// that, when `pidfile` names a file, writes its pid there (into a journal directory).
fn rig(tune: impl FnOnce(&mut RunConfig)) -> Rig {
    let (server, home) = common::server(
        Caps::new(false, false, true, vec![]).unwrap(),
        Redactor::new(),
    );
    let dir = home.path().join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    for (name, text) in [
        ("fan-out", FAN_OUT),
        ("repo-review", REVIEW),
        ("chain", CHAIN),
        ("routed", OPENROUTER),
    ] {
        fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }
    let fake_dir = home.path().join("fake");
    fs::create_dir_all(&fake_dir).unwrap();
    let script = r#"#!/bin/sh
[ "$1" = --busfactory-fake-probe ] && exit 0
env > "DIR/env.txt"
cat > "DIR/stdin.txt"
if [ -f "DIR/pidfile" ]; then p=$(cat "DIR/pidfile"); echo $$ > "$p"; fi
printf '%s\n' "$@" > "DIR/argv.txt"
trap 'echo "{\"type\":\"RunFinished\",\"run\":\"L1\",\"status\":\"cancelled\",\"turns\":1,\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"cost_usd\":0.0},\"summary\":\"stopped\"}"; echo "{\"type\":\"SessionEnd\",\"session\":\"S1\",\"exit_code\":7}"; exit 7' INT
echo '{"type":"RunStarted","run":"L1","agent":"lead"}'
while :; do sleep 0.1; done
"#
    .replace("DIR", fake_dir.to_str().unwrap());
    let fake = fake_dir.join("busfactory");
    fs::write(&fake, script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = RunConfig::new(fake, 20.0);
    tune(&mut cfg);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    Rig {
        server: server.with_runs(cfg),
        home,
        fake_dir,
        rt,
    }
}

impl Rig {
    fn call(&self, tool: &str, args: Value) -> Value {
        let r = self.rt.block_on(self.server.call_async(
            None,
            None,
            tool,
            args.as_object().cloned(),
            Instant::now(),
        ));
        serde_json::to_value(r.unwrap()).unwrap()
    }

    /// A journal of `text` under the state directory, as a scheduled run keeps it, and the child's pid
    /// goes into it.
    fn journal(&self, text: &str) -> Run {
        let wf = Workflow::parse("x", text).unwrap();
        let agents = discover(None, &self.home.path().join("proj"), None, &[], &[])
            .unwrap()
            .agents;
        let plan = compile(&wf, text, &agents, &Redactor::new()).unwrap();
        let run = Run::create(&self.home.paths.state.join("workflow-runs"), &plan).unwrap();
        let dir = self
            .home
            .paths
            .state
            .join("workflow-runs")
            .join(run.run_id().to_string());
        fs::write(
            self.fake_dir.join("pidfile"),
            dir.join("pid").to_str().unwrap(),
        )
        .unwrap();
        run
    }

    fn run_flow(&self, name: &str, extra: Value) -> Value {
        let mut args = json!({ "name": name, "scope": "project", "input": "the issue" });
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            args[k] = v;
        }
        self.call("workflow_run", args)
    }

    fn status_until(&self, run: &str, done: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.call("run_status", json!({ "run": run, "wait_ms": 300 }));
            let body = r["structuredContent"].clone();
            if done(&body) {
                return body;
            }
            assert!(Instant::now() < until, "run_status never got there: {r}");
        }
    }

    fn argv(&self) -> Vec<String> {
        // The child writes it a moment after the start answers.
        let until = Instant::now() + Duration::from_secs(5);
        while !self.started() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::read_to_string(self.fake_dir.join("argv.txt"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn started(&self) -> bool {
        self.fake_dir.join("argv.txt").exists()
    }

    fn cancel(&self, run: &str) {
        self.call("run_cancel", json!({ "run": run }));
    }
}

fn is_error(r: &Value) -> bool {
    r["isError"] == true
}

fn message(r: &Value) -> String {
    r["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn handle(r: &Value) -> String {
    assert!(!is_error(r), "{r}");
    r["structuredContent"]["run"].as_str().unwrap().to_owned()
}

fn accounts(run: &mut Run, keys: &[&str]) {
    for k in keys {
        run.apply(Input::SetAccount {
            step: (*k).into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
}

fn done(run: &mut Run, key: &str) {
    run.apply(Input::Report {
        step: key.into(),
        outcome: Outcome::Completed {
            artifact_valid: true,
        },
    })
    .unwrap();
}

/// plan finished, code and tests running at once.
fn fan_out_running(run: &mut Run) {
    accounts(run, &["plan", "code", "tests", "build"]);
    run.apply(Input::Advance).unwrap();
    done(run, "plan");
    run.apply(Input::Advance).unwrap();
}

/// code and tests finished too, build waiting for a person's yes to `shell` and `repo_write`.
fn fan_out_held(run: &mut Run) {
    fan_out_running(run);
    done(run, "code");
    done(run, "tests");
    run.apply(Input::Advance).unwrap();
}

fn step<'a>(status: &'a Value, key: &str) -> &'a Value {
    status["scheduler"]["steps"]
        .as_array()
        .unwrap_or_else(|| panic!("no scheduler steps in {status}"))
        .iter()
        .find(|s| s["step"] == key)
        .unwrap_or_else(|| panic!("no step {key} in {status}"))
}

#[test]
fn j480_workflow_list_says_which_runner_a_workflow_uses_and_calls_none_not_runnable() {
    let r = rig(|_| {});
    let listed = r.call("workflow_list", json!({}));
    let rows = listed["structuredContent"]["workflows"]
        .as_array()
        .unwrap()
        .clone();
    let row = |name: &str| {
        rows.iter()
            .find(|w| w["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {rows:?}"))
            .clone()
    };
    for (name, runner) in [
        ("fan-out", "scheduler"),
        ("repo-review", "scheduler"),
        ("chain", "chain"),
    ] {
        assert_eq!(row(name)["runnable"], true, "{name}: {}", row(name));
        assert_eq!(row(name)["ok"], true, "{name}: {}", row(name));
        assert_eq!(row(name)["runner"], runner, "{name}: {}", row(name));
    }
    // What no runner can start is still said, with the reason.
    assert_eq!(row("routed")["runnable"], false);
}

#[test]
fn j480_workflow_run_starts_a_parent_and_isolation_workflow_and_run_status_reports_its_steps() {
    let r = rig(|c| c.max_concurrent = 3);
    let mut journal = r.journal(REVIEW);
    let started = r.run_flow("repo-review", json!({}));
    let run = handle(&started);
    assert_eq!(
        started["structuredContent"]["status"], "starting",
        "{started}"
    );
    // The child is the scheduled path: the same command as before, the input on stdin.
    let argv = r.argv();
    assert!(
        argv.windows(3)
            .any(|w| w == ["run", "--workflow", "repo-review"]),
        "{argv:?}"
    );

    // The lead is held for the workflow's own approvals, and the isolated audit under it is queued.
    journal.apply(Input::Advance).unwrap();
    accounts(&mut journal, &["audit"]);
    let status = r.status_until(&run, |b| b["scheduler"]["steps"].is_array());
    assert_eq!(
        status["scheduler"]["run_id"],
        journal.run_id().to_string(),
        "{status}"
    );
    assert_eq!(step(&status, "audit")["parent"], "lead", "{status}");
    assert_eq!(step(&status, "lead")["parent"], Value::Null, "{status}");
    assert_eq!(step(&status, "audit")["status"], "queued", "{status}");
    assert_eq!(step(&status, "lead")["status"], "held", "{status}");
    assert!(
        step(&status, "lead")["held_for"]
            .as_array()
            .is_some_and(|h| !h.is_empty()),
        "{status}"
    );
    assert_eq!(status["scheduler"]["running"], json!([]), "{status}");
    r.cancel(&run);
}

#[test]
fn j480_run_status_lists_the_steps_running_at_once_and_never_more_than_the_cap() {
    let r = rig(|c| c.max_concurrent = 2);
    let mut journal = r.journal(FAN_OUT);
    let run = handle(&r.run_flow("fan-out", json!({})));
    fan_out_running(&mut journal);
    let status = r.status_until(&run, |b| b["scheduler"]["steps"].is_array());
    let running = status["scheduler"]["running"].as_array().unwrap();
    assert_eq!(running, &[json!("code"), json!("tests")], "{status}");
    assert!(running.len() <= 2, "the cap is 2: {status}");
    for key in ["code", "tests"] {
        assert_eq!(step(&status, key)["status"], "running", "{status}");
    }
    assert_eq!(step(&status, "plan")["status"], "done", "{status}");
    assert_eq!(step(&status, "build")["status"], "queued", "{status}");
    assert_eq!(status["scheduler"]["live"], true, "{status}");
    r.cancel(&run);
}

#[test]
fn j480_a_fan_out_wider_than_max_concurrent_runs_is_held_to_the_cap() {
    // fan-out may run two steps at once; one at a time is all this server allows.
    let r = rig(|_| {});
    let refused = r.run_flow("fan-out", json!({}));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("--max-concurrent-runs"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");

    // With room for two it starts.
    let r = rig(|c| c.max_concurrent = 2);
    let run = handle(&r.run_flow("fan-out", json!({})));
    r.cancel(&run);
}

#[test]
fn j480_max_runs_counts_every_step_of_a_scheduler_workflow() {
    let r = rig(|c| {
        c.max_runs = 5;
        c.max_concurrent = 8;
    });
    // Four scheduled steps use four of the five runs.
    let first = handle(&r.run_flow("fan-out", json!({})));
    let again = r.run_flow("fan-out", json!({}));
    assert!(is_error(&again), "{again}");
    assert!(
        message(&again).contains("--max-runs"),
        "{}",
        message(&again)
    );
    // One more run still fits, and then nothing does.
    let chain = handle(&r.run_flow("chain", json!({})));
    let last = r.run_flow("chain", json!({}));
    assert!(is_error(&last), "{last}");
    assert!(message(&last).contains("--max-runs"), "{}", message(&last));
    r.cancel(&first);
    r.cancel(&chain);
}

#[test]
fn j480_workflow_resume_continues_an_interrupted_run() {
    let r = rig(|c| c.max_concurrent = 2);
    let mut journal = r.journal(FAN_OUT);
    fan_out_running(&mut journal);
    let id = journal.run_id().to_string();
    // The process went away with code and tests running.
    drop(journal);

    let resumed = r.call("workflow_resume", json!({ "run_id": id }));
    let run = handle(&resumed);
    assert_eq!(
        resumed["structuredContent"]["status"], "starting",
        "{resumed}"
    );
    let argv = r.argv();
    let at = argv
        .iter()
        .position(|a| a == "workflow")
        .unwrap_or_else(|| panic!("{argv:?}"));
    assert_eq!(
        argv[at..at + 3],
        ["workflow", "resume", id.as_str()],
        "{argv:?}"
    );
    for flag in ["--json", "dont-ask"] {
        assert!(argv.iter().any(|a| a == flag), "{flag} in {argv:?}");
    }
    // Nothing to read: the input was saved with the run, so stdin is closed empty.
    assert_eq!(
        fs::read_to_string(r.fake_dir.join("stdin.txt")).unwrap(),
        ""
    );
    // The cost cap goes with it, as it does for a new run.
    assert!(fs::read_to_string(r.fake_dir.join("env.txt"))
        .unwrap()
        .contains("BUSFACTORY_MAX_COST_USD=20"));

    let status = r.status_until(&run, |b| b["scheduler"]["steps"].is_array());
    assert_eq!(status["scheduler"]["run_id"], id, "{status}");
    assert_eq!(status["scheduler"]["live"], false, "{status}");
    assert_eq!(step(&status, "code")["status"], "interrupted", "{status}");
    assert_eq!(step(&status, "plan")["status"], "done", "{status}");
    r.cancel(&run);

    // A run id this machine has no journal for, and text that is no id, start nothing.
    let r = rig(|_| {});
    for bad in ["01900000-0000-7000-8000-000000000000", "../../etc", ""] {
        let refused = r.call("workflow_resume", json!({ "run_id": bad }));
        assert!(
            refused["isError"] == true
                || refused.get("code").is_some()
                || refused["error"].is_object(),
            "{bad}: {refused}"
        );
        assert!(!r.started(), "{bad}: nothing was started");
    }
}

#[test]
fn j480_workflow_resume_counts_against_the_run_caps() {
    let r = rig(|c| c.max_concurrent = 2);
    let mut journal = r.journal(FAN_OUT);
    fan_out_running(&mut journal);
    let id = journal.run_id().to_string();
    drop(journal);
    let live = handle(&r.run_flow("chain", json!({})));
    let second = handle(&r.run_flow("chain", json!({})));
    let refused = r.call("workflow_resume", json!({ "run_id": id }));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("--max-concurrent-runs"),
        "{}",
        message(&refused)
    );
    r.cancel(&live);
    r.cancel(&second);
}

#[test]
fn j480_a_client_cannot_approve_a_step_held_for_the_keyboard() {
    // build is held for shell and repo_write by the workflow's own [approvals].
    let r = rig(|c| c.max_concurrent = 2);
    let refused = r.run_flow("fan-out", json!({ "approve": ["build"] }));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("keyboard"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");
    let unknown = r.run_flow("fan-out", json!({ "approve": ["nosuchstep"] }));
    assert!(is_error(&unknown), "{unknown}");
    assert!(!r.started());

    // The same for a run that stopped at that step.
    let mut journal = r.journal(FAN_OUT);
    fan_out_held(&mut journal);
    let id = journal.run_id().to_string();
    drop(journal);
    let refused = r.call(
        "workflow_resume",
        json!({ "run_id": id, "approve": ["build"] }),
    );
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("keyboard"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");
    // A step that is not waiting for anything is not approved either.
    let idle = r.call(
        "workflow_resume",
        json!({ "run_id": id, "approve": ["code"] }),
    );
    assert!(is_error(&idle), "{idle}");
    assert!(!r.started());

    // Resuming without an approval is fine: the child stops at build again and says so.
    let run = handle(&r.call("workflow_resume", json!({ "run_id": id })));
    assert!(!r.argv().iter().any(|a| a == "--approve"), "{:?}", r.argv());
    r.cancel(&run);
}

#[test]
fn j480_approve_names_steps_for_the_child_only_when_nothing_holds_them_for_the_keyboard() {
    let r = rig(|c| c.max_concurrent = 2);
    let run = handle(&r.run_flow("fan-out", json!({ "approve": ["code"] })));
    let argv = r.argv();
    assert!(
        argv.windows(2).any(|w| w == ["--approve", "code"]),
        "{argv:?}"
    );
    r.cancel(&run);
}

#[test]
fn j480_the_resume_tool_and_the_approve_argument_exist_only_with_the_run_flag() {
    let r = rig(|_| {});
    let tools = r.server.tools();
    let named = |n: &str| tools.iter().find(|t| t.name == n);
    let resume = named("workflow_resume").expect("workflow_resume is listed with --allow run");
    let schema = serde_json::to_value(&*resume.input_schema).unwrap();
    assert_eq!(schema["required"], json!(["run_id"]), "{schema}");
    assert!(schema["properties"]["approve"].is_object(), "{schema}");
    let run = serde_json::to_value(&*named("workflow_run").unwrap().input_schema).unwrap();
    assert!(run["properties"]["approve"].is_object(), "{run}");
    assert_eq!(
        run["required"],
        json!(["name", "scope", "input"]),
        "approve is optional: {run}"
    );

    let (off, _home) = common::server(Caps::default(), Redactor::new());
    assert!(!off.tools().iter().any(|t| t.name == "workflow_resume"));
}

#[test]
fn j480_a_workflow_neither_runner_can_run_still_starts_nothing() {
    let r = rig(|_| {});
    let refused = r.run_flow("routed", json!({}));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("openrouter runtime"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");
}
