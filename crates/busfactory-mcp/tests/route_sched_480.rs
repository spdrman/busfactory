//! #480 (J10): `route_run` over MCP hands a route to the scheduler, `execution_status` reports its stops,
//! `journey_resume` carries a stopped run on, and the caps and the person's yes stay where they were.
//! The child is a stand-in for `busfactory` that records how it was started and keeps a pid in the
//! run's journal directory, the way a scheduled run does (#312); the journals are written with the
//! scheduler's own durable API. The real binary is exercised in `crates/busfactory/tests/route_run_480.rs`.
#![cfg(unix)]

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use busfactory_core::driver::discover::discover;
use busfactory_core::process::Run as _;
use busfactory_core::route::compile::compile;
use busfactory_core::route::durable::{Input, Run};
use busfactory_core::route::sched::Outcome;
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use busfactory_mcp::{Caps, Server, ShiftConfig};
use busfactory_testkit::Xdg;
use serde_json::{json, Value};

const FAN_OUT: &str = include_str!("../../../fixtures/routes/graph/fan-out.toml");
const REVIEW: &str = include_str!("../../../fixtures/routes/graph/repo-review.toml");
const CHAIN: &str = "description = \"Plan, then build\"\n\n\
    [[stop]]\ndriver = \"plan\"\nprompt = \"Plan this: {{input}}\"\n\n\
    [[stop]]\ndriver = \"general\"\nprompt = \"Build it: {{prev.summary}}\"\n";
const CROSSING: &str = "name = \"crossing\"\ndescription = \"Draft, then review on another account\"\n\n\
    [[stop]]\nid = \"draft\"\ndriver = \"plan\"\nrequires = [\"repo_read\"]\nprompt = \"Draft: {{input}}\"\n\n\
    [[stop]]\nid = \"review\"\ndriver = \"explore\"\nrequires = [\"repo_read\"]\nprompt = \"Review: {{stops.draft.summary}}\"\n\n\
    [[connection]]\nfrom = \"draft\"\nto = \"review\"\n";
const OPENROUTER: &str = "description = \"One stop on openrouter\"\n\n\
    [[stop]]\ndriver = \"plan\"\nruntime = \"openrouter\"\nprompt = \"Plan this: {{input}}\"\n";

struct Rig {
    server: Server,
    home: Xdg,
    fake_dir: PathBuf,
    rt: tokio::runtime::Runtime,
}

/// A server with the run flag, the three routes above (and the one it is asked for), and a child
/// that, when `pidfile` names a file, writes its pid there (into a journal directory).
fn rig(tune: impl FnOnce(&mut ShiftConfig)) -> Rig {
    let (server, home) = common::server(
        Caps::new(false, false, true, vec![]).unwrap(),
        Redactor::new(),
    );
    let dir = home.path().join("proj/.busfactory/routes");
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
echo $$ > "DIR/childpid"
if [ -f "DIR/pidfile" ]; then p=$(cat "DIR/pidfile"); echo $$ > "$p"; fi
printf '%s\n' "$@" > "DIR/argv.txt"
trap 'echo "{\"type\":\"ShiftFinished\",\"run\":\"L1\",\"status\":\"cancelled\",\"turns\":1,\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"cost_usd\":0.0},\"summary\":\"stopped\"}"; echo "{\"type\":\"SessionEnd\",\"session\":\"S1\",\"exit_code\":7}"; exit 7' INT
echo '{"type":"ShiftStarted","shift":"L1","driver":"lead"}'
while :; do sleep 0.1; done
"#
    .replace("DIR", fake_dir.to_str().unwrap());
    let fake = fake_dir.join("busfactory");
    fs::write(&fake, script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = ShiftConfig::new(fake, 20.0);
    // Room for the worst case of a fan-out (12 runs), which the default of 10 does not have.
    cfg.max_executions = 100;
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
        let wf = Route::parse("x", text).unwrap();
        let drivers = discover(None, &self.home.path().join("proj"), None, &[], &[])
            .unwrap()
            .drivers;
        let plan = compile(&wf, text, &drivers, &Redactor::new()).unwrap();
        let run = Run::create(&self.home.paths.state.join("route-runs"), &plan).unwrap();
        let dir = self
            .home
            .paths
            .state
            .join("route-runs")
            .join(run.journey_id().to_string());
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
        self.call("route_run", args)
    }

    fn status_until(&self, run: &str, done: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.call(
                "execution_status",
                json!({ "execution": run, "wait_ms": 300 }),
            );
            let body = r["structuredContent"].clone();
            if done(&body) {
                return body;
            }
            assert!(
                Instant::now() < until,
                "execution_status never got there: {r}"
            );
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
        self.call("execution_cancel", json!({ "execution": run }));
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
    r["structuredContent"]["execution"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn accounts(run: &mut Run, keys: &[&str]) {
    for k in keys {
        run.apply(Input::SetAccount {
            stop: (*k).into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
}

fn done(run: &mut Run, key: &str) {
    run.apply(Input::Report {
        stop: key.into(),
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

fn stop<'a>(status: &'a Value, key: &str) -> &'a Value {
    status["route_scheduler"]["stops"]
        .as_array()
        .unwrap_or_else(|| panic!("no scheduler stops in {status}"))
        .iter()
        .find(|s| s["stop"] == key)
        .unwrap_or_else(|| panic!("no stop {key} in {status}"))
}

#[test]
fn j480_route_list_says_which_runner_a_route_uses_and_calls_none_not_runnable() {
    let r = rig(|_| {});
    let listed = r.call("route_list", json!({}));
    let rows = listed["structuredContent"]["routes"]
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
        ("fan-out", "route_scheduler"),
        ("repo-review", "route_scheduler"),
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
fn j480_route_run_starts_a_parent_and_isolation_route_and_run_status_reports_its_stops() {
    let r = rig(|c| c.max_concurrent_executions = 3);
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
            .any(|w| w == ["run", "--route", "repo-review"]),
        "{argv:?}"
    );

    // The lead is held for the route's own approvals, and the isolated audit under it is queued.
    journal.apply(Input::Advance).unwrap();
    accounts(&mut journal, &["audit"]);
    let status = r.status_until(&run, |b| b["route_scheduler"]["stops"].is_array());
    assert_eq!(
        status["route_scheduler"]["journey_id"],
        journal.journey_id().to_string(),
        "{status}"
    );
    assert_eq!(stop(&status, "audit")["parent"], "lead", "{status}");
    assert_eq!(stop(&status, "lead")["parent"], Value::Null, "{status}");
    assert_eq!(stop(&status, "audit")["status"], "queued", "{status}");
    assert_eq!(stop(&status, "lead")["status"], "held", "{status}");
    assert!(
        stop(&status, "lead")["held_for"]
            .as_array()
            .is_some_and(|h| !h.is_empty()),
        "{status}"
    );
    assert_eq!(status["route_scheduler"]["running"], json!([]), "{status}");
    r.cancel(&run);
}

#[test]
fn j480_run_status_lists_the_stops_running_at_once_and_never_more_than_the_cap() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    let mut journal = r.journal(FAN_OUT);
    let run = handle(&r.run_flow("fan-out", json!({})));
    fan_out_running(&mut journal);
    let status = r.status_until(&run, |b| b["route_scheduler"]["stops"].is_array());
    let running = status["route_scheduler"]["running"].as_array().unwrap();
    assert_eq!(running, &[json!("code"), json!("tests")], "{status}");
    assert!(running.len() <= 2, "the cap is 2: {status}");
    for key in ["code", "tests"] {
        assert_eq!(stop(&status, key)["status"], "running", "{status}");
    }
    assert_eq!(stop(&status, "plan")["status"], "done", "{status}");
    assert_eq!(stop(&status, "build")["status"], "queued", "{status}");
    assert_eq!(status["route_scheduler"]["live"], true, "{status}");
    r.cancel(&run);
}

/// Whether the child is (soon) started with `--max-parallel want`.
fn max_parallel_is(r: &Rig, want: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let argv = r.argv();
        if argv
            .iter()
            .position(|a| a == "--max-parallel")
            .is_some_and(|at| argv[at + 1] == want)
        {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn j480_a_fan_out_wider_than_max_concurrent_runs_is_held_to_the_cap() {
    // fan-out may run two stops at once; one at a time is all this server allows, so it starts
    // with its width cut to 1 (#475 decision 2.3: clamp, not refuse).
    let r = rig(|_| {});
    let run = handle(&r.run_flow("fan-out", json!({})));
    let argv = r.argv();
    let at = argv
        .iter()
        .position(|a| a == "--max-parallel")
        .unwrap_or_else(|| panic!("{argv:?}"));
    assert_eq!(argv[at + 1], "1", "{argv:?}");
    // The flag goes before the `--` that ends the options, and the plan is not touched.
    assert!(
        at < argv.iter().position(|a| a == "--").unwrap(),
        "{argv:?}"
    );
    r.cancel(&run);

    // With room for two it starts at its own width.
    let r = rig(|c| c.max_concurrent_executions = 2);
    let run = handle(&r.run_flow("fan-out", json!({})));
    assert!(max_parallel_is(&r, "2"), "{:?}", r.argv());
    r.cancel(&run);

    // Room for three, two of it taken by a live fan-out: the next one gets what is left.
    let r = rig(|c| c.max_concurrent_executions = 3);
    let first = handle(&r.run_flow("fan-out", json!({})));
    assert!(max_parallel_is(&r, "2"), "{:?}", r.argv());
    let second = handle(&r.run_flow("fan-out", json!({})));
    assert!(max_parallel_is(&r, "1"), "{:?}", r.argv());
    r.cancel(&first);
    r.cancel(&second);
}

#[test]
fn j480_a_run_is_refused_when_live_runs_already_fill_the_cap() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    let wide = handle(&r.run_flow("fan-out", json!({})));
    // The fan-out takes both slots (its width), so nothing else starts, not even one chain.
    let refused = r.run_flow("chain", json!({}));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("--max-concurrent-executions"),
        "{}",
        message(&refused)
    );
    r.cancel(&wide);
}

#[test]
fn j480_max_runs_counts_the_worst_case_driver_runs_of_a_scheduler_route() {
    // fan-out has four stops and a connection back that may be taken twice: at most 4 + 2 * 4 = 12 runs.
    let r = rig(|c| {
        c.max_executions = 13;
        c.max_concurrent_executions = 3;
    });
    let first = handle(&r.run_flow("fan-out", json!({})));
    let again = r.run_flow("fan-out", json!({}));
    assert!(is_error(&again), "{again}");
    assert!(
        message(&again).contains("--max-executions"),
        "{}",
        message(&again)
    );
    // One more run still fits, and then nothing does.
    let chain = handle(&r.run_flow("chain", json!({})));
    let last = r.run_flow("chain", json!({}));
    assert!(is_error(&last), "{last}");
    assert!(
        message(&last).contains("--max-executions"),
        "{}",
        message(&last)
    );
    r.cancel(&first);
    r.cancel(&chain);
}

#[test]
fn j480_route_resume_continues_an_interrupted_run() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    let mut journal = r.journal(FAN_OUT);
    fan_out_running(&mut journal);
    let id = journal.journey_id().to_string();
    // The process went away with code and tests running.
    drop(journal);

    let resumed = r.call("journey_resume", json!({ "journey_id": id }));
    let run = handle(&resumed);
    assert_eq!(
        resumed["structuredContent"]["status"], "starting",
        "{resumed}"
    );
    let argv = r.argv();
    let at = argv
        .iter()
        .position(|a| a == "route")
        .unwrap_or_else(|| panic!("{argv:?}"));
    assert_eq!(
        argv[at..at + 3],
        ["route", "resume", id.as_str()],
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

    let status = r.status_until(&run, |b| b["route_scheduler"]["stops"].is_array());
    assert_eq!(status["route_scheduler"]["journey_id"], id, "{status}");
    assert_eq!(status["route_scheduler"]["live"], false, "{status}");
    assert_eq!(stop(&status, "code")["status"], "interrupted", "{status}");
    assert_eq!(stop(&status, "plan")["status"], "done", "{status}");
    r.cancel(&run);

    // A run id this machine has no journal for, and text that is no id, start nothing.
    let r = rig(|_| {});
    for bad in ["01900000-0000-7000-8000-000000000000", "../../etc", ""] {
        let refused = r.call("journey_resume", json!({ "journey_id": bad }));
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
fn j480_route_resume_counts_against_the_run_caps() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    let mut journal = r.journal(FAN_OUT);
    fan_out_running(&mut journal);
    let id = journal.journey_id().to_string();
    drop(journal);
    let live = handle(&r.run_flow("chain", json!({})));
    let second = handle(&r.run_flow("chain", json!({})));
    let refused = r.call("journey_resume", json!({ "journey_id": id }));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("--max-concurrent-executions"),
        "{}",
        message(&refused)
    );
    r.cancel(&live);
    r.cancel(&second);
}

#[test]
fn j480_a_resume_is_charged_the_worst_case_left() {
    // fan-out may start 12 driver shifts (four stops, and a connection back taken twice). Three are started
    // when the process goes away, so a resume may still start 9, whatever the stops left count.
    let stopped = |r: &Rig| {
        let mut journal = r.journal(FAN_OUT);
        fan_out_running(&mut journal);
        journal.journey_id().to_string()
    };
    let r = rig(|c| {
        c.max_executions = 8;
        c.max_concurrent_executions = 3;
    });
    let id = stopped(&r);
    let refused = r.call("journey_resume", json!({ "journey_id": id }));
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("--max-executions"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");
    let r = rig(|c| {
        c.max_executions = 9;
        c.max_concurrent_executions = 3;
    });
    let id = stopped(&r);
    let run = handle(&r.call("journey_resume", json!({ "journey_id": id })));
    let again = r.run_flow("chain", json!({}));
    assert!(is_error(&again), "{again}");
    assert!(
        message(&again).contains("--max-executions"),
        "{}",
        message(&again)
    );
    r.cancel(&run);
}

#[test]
fn j480_a_client_cannot_approve_a_stop_held_for_the_keyboard() {
    // build is held for shell and repo_write by the route's own [approvals].
    let r = rig(|c| c.max_concurrent_executions = 2);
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

    // The same for a run that stopped at that stop.
    let mut journal = r.journal(FAN_OUT);
    fan_out_held(&mut journal);
    let id = journal.journey_id().to_string();
    drop(journal);
    let refused = r.call(
        "journey_resume",
        json!({ "journey_id": id, "approve": ["build"] }),
    );
    assert!(is_error(&refused), "{refused}");
    assert!(
        message(&refused).contains("keyboard"),
        "{}",
        message(&refused)
    );
    assert!(!r.started(), "nothing was started");
    // A stop that is not waiting for anything is not approved either.
    let idle = r.call(
        "journey_resume",
        json!({ "journey_id": id, "approve": ["code"] }),
    );
    assert!(is_error(&idle), "{idle}");
    assert!(!r.started());

    // Resuming without an approval is fine: the child stops at build again and says so.
    let run = handle(&r.call("journey_resume", json!({ "journey_id": id })));
    assert!(!r.argv().iter().any(|a| a == "--approve"), "{:?}", r.argv());
    r.cancel(&run);
}

#[test]
fn j480_a_client_approves_a_driver_handoff_and_the_journey_goes_on() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    fs::write(
        r.home.path().join("proj/.busfactory/routes/crossing.toml"),
        CROSSING,
    )
    .unwrap();
    let mut journal = r.journal(CROSSING);
    for (stop, account) in [("draft", "main"), ("review", "other")] {
        journal
            .apply(Input::SetAccount {
                stop: stop.into(),
                provider: "anthropic".into(),
                account: account.into(),
            })
            .unwrap();
    }
    journal.apply(Input::Advance).unwrap();
    done(&mut journal, "draft");
    journal.apply(Input::Advance).unwrap();
    let id = journal.journey_id().to_string();
    drop(journal);

    let resumed = r.call(
        "journey_resume",
        json!({ "journey_id": id, "approve": ["review"] }),
    );
    let run = handle(&resumed);
    let argv = r.argv();
    assert!(
        argv.windows(2).any(|w| w == ["--approve", "review"]),
        "{argv:?}"
    );
    r.cancel(&run);
}

#[test]
fn j480_approve_names_stops_for_the_child_only_when_nothing_holds_them_for_the_keyboard() {
    let r = rig(|c| c.max_concurrent_executions = 2);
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
    let resume = named("journey_resume").expect("journey_resume is listed with --allow run");
    let schema = serde_json::to_value(&*resume.input_schema).unwrap();
    assert_eq!(schema["required"], json!(["journey_id"]), "{schema}");
    assert!(schema["properties"]["approve"].is_object(), "{schema}");
    let run = serde_json::to_value(&*named("route_run").unwrap().input_schema).unwrap();
    assert!(run["properties"]["approve"].is_object(), "{run}");
    assert_eq!(
        run["required"],
        json!(["name", "scope", "input"]),
        "approve is optional: {run}"
    );

    let (off, _home) = common::server(Caps::default(), Redactor::new());
    assert!(!off.tools().iter().any(|t| t.name == "journey_resume"));
}

#[test]
fn j480_a_route_neither_runner_can_run_still_starts_nothing() {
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

/// The child's pid, once the stand-in has written it.
fn child_pid(r: &Rig) -> String {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(p) = fs::read_to_string(r.fake_dir.join("childpid")) {
            if !p.trim().is_empty() {
                return p.trim().to_owned();
            }
        }
        assert!(Instant::now() < until, "the child never wrote its pid");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A journal of fan-out that names `pid` in its pid file, which was last written `age` ago.
fn claimed_journal(r: &Rig, pid: &str, age: Duration) -> Run {
    let mut run = r.journal(FAN_OUT);
    // A journal has an attempt to read once the scheduler has been advanced.
    fan_out_running(&mut run);
    let path = r
        .home
        .paths
        .state
        .join("route-runs")
        .join(run.journey_id().to_string())
        .join("pid");
    let f = fs::File::create(&path).unwrap();
    std::io::Write::write_all(&mut &f, pid.as_bytes()).unwrap();
    f.set_modified(std::time::SystemTime::now() - age).unwrap();
    run
}

#[test]
fn j480_run_status_ignores_a_journal_whose_pid_file_is_older_than_the_child() {
    let r = rig(|c| c.max_concurrent_executions = 3);
    let run = handle(&r.run_flow("fan-out", json!({})));
    let pid = child_pid(&r);
    // Another journey's journal that names the same pid (pids are reused), written an hour before.
    let stale = claimed_journal(&r, &pid, Duration::from_secs(3600));
    // Nothing else tells this journal from the child's but the age of its pid file.
    std::thread::sleep(Duration::from_millis(500));
    let status =
        r.call("execution_status", json!({ "execution": run }))["structuredContent"].clone();
    assert!(
        status.get("route_scheduler").is_none_or(Value::is_null),
        "{status}"
    );
    // The same pid, written after the child started, is the child's.
    drop(stale);
    let mine = claimed_journal(&r, &pid, Duration::ZERO);
    let status = r.status_until(&run, |b| b["route_scheduler"]["stops"].is_array());
    assert_eq!(
        status["route_scheduler"]["journey_id"],
        mine.journey_id().to_string(),
        "{status}"
    );
    r.cancel(&run);
}

#[test]
fn j480_run_status_of_a_driver_run_never_looks_for_a_journal() {
    let r = rig(|_| {});
    let run = handle(&r.call(
        "driver_run",
        json!({ "name": "general", "input": "the issue" }),
    ));
    let pid = child_pid(&r);
    let _journal = claimed_journal(&r, &pid, Duration::ZERO);
    for _ in 0..3 {
        let status = r.call(
            "execution_status",
            json!({ "execution": run, "wait_ms": 200 }),
        )["structuredContent"]
            .clone();
        assert!(
            status.get("route_scheduler").is_none_or(Value::is_null),
            "{status}"
        );
    }
    r.cancel(&run);
}

#[test]
fn j480_route_resume_refuses_a_run_planned_in_another_project() {
    let r = rig(|c| c.max_concurrent_executions = 2);
    // Planned from a route this project does not have.
    let mut elsewhere = r.journal(&FAN_OUT.replace("name = \"fan-out\"", "name = \"elsewhere\""));
    fan_out_running(&mut elsewhere);
    // Planned under a name this project has, from a different file.
    let mut changed = r.journal(&FAN_OUT.replace("name = \"fan-out\"", "name = \"chain\""));
    fan_out_running(&mut changed);
    let ids = [
        elsewhere.journey_id().to_string(),
        changed.journey_id().to_string(),
    ];
    // The processes that wrote them are gone.
    drop(elsewhere);
    drop(changed);
    for id in ids {
        let refused = r.call("journey_resume", json!({ "journey_id": id }));
        assert!(is_error(&refused), "{refused}");
        assert!(!r.started(), "nothing was started for {id}");
    }
}

#[test]
fn j800_4_status_carries_the_clis_of_a_journey_whose_owner_holds_its_lock() {
    use busfactory_core::live::{
        Caps, Change, CliEvent, CliState, JourneyEvent, LiveFile, Registry, Usage,
    };
    let r = rig(|c| c.max_concurrent_executions = 3);
    let mut journal = r.journal(REVIEW);
    let run = handle(&r.run_flow("repo-review", json!({})));
    journal.apply(Input::Advance).unwrap();
    accounts(&mut journal, &["audit"]);
    let before = r.status_until(&run, |b| b["route_scheduler"]["stops"].is_array());
    assert!(before.get("clis").is_none(), "{before}");

    let (id, cli) = (journal.journey_id(), uuid::Uuid::from_u128(11));
    let mut registry = Registry::new(Caps {
        journeys: 4,
        shifts: 8,
        clis_per_account: 4,
    });
    let tell = |registry: &mut Registry, at_unix_ms: u64, change: Change| {
        registry.apply(&JourneyEvent {
            journey: id,
            at_unix_ms,
            change,
        });
    };
    tell(
        &mut registry,
        0,
        Change::Started {
            route: "repo-review".into(),
            project: "/repo".into(),
        },
    );
    let started = Change::CliStarted {
        cli,
        stop: "lead".into(),
        attempt: 1,
        account: "claude".into(),
    };
    tell(&mut registry, 1_000, started);
    let working = CliEvent::State {
        state: CliState::Working,
    };
    tell(
        &mut registry,
        2_000,
        Change::Cli {
            cli,
            event: working,
        },
    );
    let usage = Usage {
        input_tokens: 90,
        output_tokens: 10,
        ..Usage::default()
    };
    tell(
        &mut registry,
        3_000,
        Change::Cli {
            cli,
            event: CliEvent::Usage { usage },
        },
    );

    let dir = r.home.paths.state.join("route-runs").join(id.to_string());
    let mut owner = LiveFile::own(&dir).unwrap();
    owner.write_now(&registry.journeys()[&id], 4_000).unwrap();
    let with = r.status_until(&run, |b| b["clis"].is_array());
    let row = &with["clis"][0];
    assert_eq!(row["stop"], "lead", "{with}");
    assert_eq!(row["state"]["state"], "working", "{with}");
    assert_eq!(row["usage"]["input_tokens"], 90, "{with}");
    assert!(
        row["usage"]["estimated_cost_usd"].is_null(),
        "an unknown cost is null, not 0: {with}"
    );
    assert!(with["route_scheduler"]["stops"].is_array(), "{with}");

    assert!(with.get("waits").is_none(), "{with}");
    let reason = Some("run busfactory route approve repo-review".to_owned());
    let stop = "lead".to_owned();
    tell(&mut registry, 5_000, Change::Held { stop, reason });
    owner.write_now(&registry.journeys()[&id], 5_000).unwrap();

    drop(owner);
    let gone = r.call("execution_status", json!({ "execution": run }));
    let gone = &gone["structuredContent"];
    assert!(gone.get("clis").is_none(), "{gone}");
    assert_eq!(gone["waits"][0]["stop"], "lead", "{gone}");
    let why = gone["waits"][0]["reason"].as_str().unwrap();
    assert!(why.contains("route approve"), "{gone}");
    r.cancel(&run);
}

fn starts_after_a_killed_resume(tune: impl FnOnce(&mut ShiftConfig), spends: f64) -> Value {
    let r = rig(tune);
    let mut journal = r.journal(FAN_OUT);
    fan_out_running(&mut journal);
    let id = journal.journey_id().to_string();
    drop(journal);
    let dir = r.home.paths.state.join("route-runs").join(&id);
    let project = r.home.path().join("proj");
    for (name, text) in [
        ("input.txt", "x"),
        ("project.txt", project.to_str().unwrap()),
        ("max_cost_usd", "5\n"),
        ("shift_costs", "0.3\n"),
    ] {
        fs::write(dir.join(name), text).unwrap();
    }
    let run = handle(&r.call("journey_resume", json!({ "journey_id": id })));
    r.argv();
    fs::write(dir.join("shift_costs"), format!("0.3\n{spends}\n")).unwrap();
    let child = fs::read_to_string(r.fake_dir.join("childpid")).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-KILL", child.trim()])
        .run_status();
    assert!(killed.unwrap().success());
    r.status_until(&run, |b| {
        !b["exit_code"].is_null() || b["status"] == "failed"
    });
    r.run_flow("chain", json!({}))
}

#[test]
fn issue_800_a_killed_resume_counts_what_it_spent_itself_and_not_what_was_spent_before() {
    let next = starts_after_a_killed_resume(|c| c.max_cost_usd = 1.0, 0.25);
    let says = "($0.25 spent, $0.75 held for a run that was killed, of $1.00, --max-cost-usd)";
    assert!(next.to_string().contains(says), "{next}");
}

#[test]
fn issue_800_a_killed_run_that_went_over_its_limit_counts_all_it_spent() {
    let limits = |c: &mut ShiftConfig| (c.max_cost_usd, c.run_max_cost_usd) = (1.0, 0.6);
    let next = starts_after_a_killed_resume(limits, 0.9);
    let left = next["structuredContent"]["max_cost_usd"].as_f64();
    assert!(left.is_some_and(|usd| (usd - 0.1).abs() < 1e-9), "{next}");
    let next = starts_after_a_killed_resume(limits, 1.2);
    let says = "the cost cap is spent ($1.20 of $1.00, --max-cost-usd)";
    assert!(next.to_string().contains(says), "{next}");
}
