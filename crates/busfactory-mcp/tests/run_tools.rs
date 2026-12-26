//! `route_run`, `execution_status` and `execution_cancel` (#104), against a stand-in for `busfactory run` that
//! plays a scripted chain (`common::fake_busfactory`). The real binary is exercised in
//! `crates/busfactory/tests/mcp_server.rs`.
#![cfg(unix)]

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use busfactory_core::Redactor;
use busfactory_mcp::{Caps, Server, ShiftConfig};
use busfactory_testkit::Xdg;
use serde_json::{json, Value};

const FLOW: &str = "description = \"Plan, then build\"\n\n\
    [[stop]]\ndriver = \"plan\"\nprompt = \"Plan this: {{input}}\"\n\n\
    [[stop]]\ndriver = \"general\"\nprompt = \"Build it: {{prev.summary}}\"\n";

struct Rig {
    server: Server,
    home: Xdg,
    fake: PathBuf,
    rt: tokio::runtime::Runtime,
}

fn rig_with(tune: impl FnOnce(&mut ShiftConfig)) -> Rig {
    let (server, home) = common::server(
        Caps::new(false, false, true, vec!["bash(cargo *)".into()]).unwrap(),
        Redactor::new(),
    );
    let dir = home.path().join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ship.toml"), FLOW).unwrap();
    let fake_dir = home.path().join("fake");
    fs::create_dir_all(&fake_dir).unwrap();
    let fake = common::fake_busfactory(&fake_dir);
    let mut cfg = ShiftConfig::new(fake.clone(), 20.0);
    tune(&mut cfg);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    Rig {
        server: server.with_runs(cfg),
        home,
        fake,
        rt,
    }
}

fn rig() -> Rig {
    rig_with(|_| {})
}

impl Rig {
    fn call(&self, tool: &str, args: Value, now: Instant) -> Value {
        let r = self.rt.block_on(self.server.call_async(
            None,
            None,
            tool,
            args.as_object().cloned(),
            now,
        ));
        serde_json::to_value(r.unwrap()).unwrap()
    }

    fn start(&self, input: &str) -> Value {
        self.call(
            "route_run",
            json!({ "name": "ship", "scope": "project", "input": input }),
            Instant::now(),
        )
    }

    fn status(&self, run: &str, wait_ms: u64) -> Value {
        let r = self.call(
            "execution_status",
            json!({ "execution": run, "wait_ms": wait_ms }),
            Instant::now(),
        );
        assert_ne!(r["isError"], true, "{r}");
        r["structuredContent"].clone()
    }

    /// Polls with a wait until `done` says so; returns the last body and every status seen.
    fn until(&self, run: &str, done: impl Fn(&Value) -> bool) -> (Value, Vec<String>) {
        let mut seen = vec!["starting".to_owned()];
        for _ in 0..100 {
            let body = self.status(run, 2000);
            let status = body["status"].as_str().unwrap().to_owned();
            if seen.last() != Some(&status) {
                seen.push(status);
            }
            if done(&body) {
                return (body, seen);
            }
        }
        panic!("the run never got there: {seen:?}");
    }

    fn fake_dir(&self) -> PathBuf {
        self.fake.parent().unwrap().to_owned()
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

fn shift_id(started: &Value) -> String {
    assert_ne!(started["isError"], true, "{started}");
    started["structuredContent"]["execution"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn run_tools_need_the_flag_and_the_session_starts_lazily() {
    // Without the flag: not listed, and a call is -32602.
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let listed: Vec<_> = server.tools().iter().map(|t| t.name.to_string()).collect();
    assert!(
        !listed
            .iter()
            .any(|n| n == "route_run" || n == "driver_run" || n.starts_with("run_")),
        "{listed:?}"
    );
    for tool in [
        "route_run",
        "driver_run",
        "execution_status",
        "execution_cancel",
    ] {
        let e = server
            .call(
                None,
                tool,
                json!({ "execution": "x" }).as_object().cloned(),
                Instant::now(),
            )
            .unwrap_err();
        assert_eq!(e.code.0, -32602, "{tool}");
    }

    // With the flag, a read-only scenario starts nothing: no child, so no session directory.
    let rig = rig();
    rig.call("route_list", json!({}), Instant::now());
    let listed: Vec<_> = rig
        .server
        .tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(
        listed[listed.len() - 5..],
        [
            "route_run",
            "driver_run",
            "execution_status",
            "execution_cancel",
            "journey_resume"
        ]
    );
    assert!(!rig.fake_dir().join("argv.txt").exists());
    assert!(!rig.fake_dir().join("session").exists());
    // A status for a handle nobody gave out is an error that says so.
    let r = rig.call(
        "execution_status",
        json!({ "execution": "run_nope" }),
        Instant::now(),
    );
    assert!(is_error(&r) && message(&r).contains("no run"), "{r}");
    assert!(!rig.fake_dir().join("argv.txt").exists());
}

#[test]
fn a_scripted_chain_goes_from_starting_to_completed_through_status() {
    let rig = rig();
    let hold = rig.fake_dir().join("hold");
    fs::write(&hold, "").unwrap();
    let started = rig.start("ok");
    assert_eq!(started["structuredContent"]["status"], "starting");
    let run = shift_id(&started);

    let (_, running) = rig.until(&run, |b| b["status"] == "running");
    assert_eq!(running, ["starting", "running"], "{running:?}");
    fs::remove_file(&hold).unwrap();
    let (done, later) = rig.until(&run, |b| !b["exit_code"].is_null());
    assert_eq!(
        later.last().map(String::as_str),
        Some("completed"),
        "{later:?}"
    );
    assert_eq!(done["exit_code"], 0);
    assert_eq!(done["session"], "SESSION1");
    let attempts: Vec<(i64, &str, &str)> = done["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["stop"].as_i64().unwrap(),
                a["driver"].as_str().unwrap(),
                a["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        attempts,
        [(1, "plan", "completed"), (2, "general", "completed")]
    );
    assert_eq!(done["usage"]["input_tokens"], 10);
    assert_eq!(done["usage"]["cost_usd"], 0.05);
    // The tail is the report, wrapped as data.
    let tail = done["tail"].as_str().unwrap();
    assert!(
        tail.starts_with("The following is the run's report."),
        "{tail}"
    );
    assert!(tail.contains("all done"), "{tail}");
    // The session the child made is there.
    assert!(rig.fake_dir().join("session/commits.jsonl.zst").exists());

    // What the child was started with: dont-ask, the pre-approval, the route, `-` after `--`
    // (the input is on stdin, see run_input.rs), and never bypass.
    let argv = fs::read_to_string(rig.fake_dir().join("argv.txt")).unwrap();
    let argv: Vec<&str> = argv.lines().collect();
    let at = |flag: &str| {
        argv.iter()
            .position(|a| *a == flag)
            .unwrap_or_else(|| panic!("{flag} in {argv:?}"))
    };
    assert_eq!(argv[at("--permission-mode") + 1], "dont-ask");
    assert_eq!(argv[at("--allow") + 1], "bash(cargo *)");
    assert_eq!(argv[at("--route") + 1], "ship");
    assert_eq!(&argv[argv.len() - 2..], ["--", "-"]);
    assert!(!argv.iter().any(|a| a.contains("bypass")), "{argv:?}");
}

#[test]
fn wait_ms_is_capped_and_returns_early_on_change() {
    // The cap: a wait of a minute on a run that is not changing returns when the cap is spent.
    let rig = rig_with(|c| c.max_wait = Duration::from_millis(300));
    let run = shift_id(&rig.start("stop"));
    let began = Instant::now();
    let body = rig.status(&run, 60_000);
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "waited {:?}",
        began.elapsed()
    );
    // The first wait ended on the child's first event or on the cap; either way a further wait
    // on a quiet run is bounded by the cap too.
    let began = Instant::now();
    let _ = rig.status(&run, 60_000);
    let _ = rig.status(&run, 60_000);
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "waited {:?}",
        began.elapsed()
    );
    assert!(
        matches!(body["status"].as_str(), Some("starting" | "running")),
        "{body}"
    );
    rig.call(
        "execution_cancel",
        json!({ "execution": run }),
        Instant::now(),
    );

    // Early return: with a long cap, a wait that spans the child's first event comes back as
    // soon as it arrives, long before the wait is spent.
    let rig = rig_with(|c| c.max_wait = Duration::from_secs(25));
    let run = shift_id(&rig.start("stop"));
    let began = Instant::now();
    let body = rig.status(&run, 20_000);
    assert_eq!(body["status"], "running", "{body}");
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "waited {:?}",
        began.elapsed()
    );
    rig.call(
        "execution_cancel",
        json!({ "execution": run }),
        Instant::now(),
    );
}

#[test]
fn a_tool_that_would_ask_is_denied_not_queued() {
    let rig = rig();
    let run = shift_id(&rig.start("ask"));
    let (done, seen) = rig.until(&run, |b| !b["exit_code"].is_null());
    // There is no state in which the shift waits for an answer: nothing here can give one.
    assert!(!seen.iter().any(|s| s.contains("waiting")), "{seen:?}");
    assert_eq!(done["status"], "partial");
    assert!(
        done["tail"].as_str().unwrap().contains("bash was denied"),
        "{done}"
    );
    // And the run was started so that nothing can ask: dont-ask, stdin closed.
    let argv = fs::read_to_string(rig.fake_dir().join("argv.txt")).unwrap();
    assert!(
        argv.contains("dont-ask") && !argv.contains("bypass"),
        "{argv}"
    );
}

#[test]
fn the_run_count_and_concurrency_caps_hold() {
    // Concurrency: the default is one at a time.
    let rig = rig();
    let first = shift_id(&rig.start("slow"));
    rig.until(&first, |b| b["status"] == "running");
    let second = rig.start("ok");
    assert!(
        is_error(&second) && message(&second).contains("most at once"),
        "{second}"
    );
    rig.call(
        "execution_cancel",
        json!({ "execution": first }),
        Instant::now(),
    );

    // The count: with 3, the fourth is an error. Each call is a minute apart for the rate limit.
    let rig = rig_with(|c| {
        c.max_executions = 3;
        c.max_concurrent_executions = 3;
    });
    let t0 = Instant::now();
    for i in 0..3u64 {
        let started = rig.call(
            "route_run",
            json!({ "name": "ship", "scope": "project", "input": "ok" }),
            t0 + Duration::from_secs(60 * i),
        );
        let run = shift_id(&started);
        rig.until(&run, |b| !b["exit_code"].is_null());
    }
    let fourth = rig.call(
        "route_run",
        json!({ "name": "ship", "scope": "project", "input": "ok" }),
        t0 + Duration::from_secs(300),
    );
    assert!(
        is_error(&fourth) && message(&fourth).contains("--max-executions"),
        "{fourth}"
    );
}

#[test]
fn the_sixth_start_in_a_minute_is_a_rate_limit_error() {
    let rig = rig_with(|c| {
        c.max_executions = 100;
        c.max_concurrent_executions = 100;
    });
    let t0 = Instant::now();
    let start = |now| {
        rig.call(
            "route_run",
            json!({ "name": "ship", "scope": "project", "input": "ok" }),
            now,
        )
    };
    for _ in 0..5 {
        assert!(!is_error(&start(t0)));
    }
    let limited = start(t0);
    assert!(
        is_error(&limited) && message(&limited).contains("rate limit"),
        "{limited}"
    );
}

#[test]
fn the_process_cost_cap_ends_the_run_with_exit_eight() {
    let rig = rig_with(|c| c.max_cost_usd = 1.0);
    let run = shift_id(&rig.start("costly"));
    let (done, _) = rig.until(&run, |b| !b["exit_code"].is_null());
    assert_eq!(done["exit_code"], 8, "{done}");
    assert_eq!(done["status"], "partial");
    assert!(
        done["tail"].as_str().unwrap().contains("budget exceeded"),
        "{done}"
    );
    // The child was given what was left of the cap, which was all of it.
    let env = fs::read_to_string(rig.fake_dir().join("env.txt")).unwrap();
    assert!(
        env.lines().any(|l| l == "BUSFACTORY_MAX_COST_USD=1"),
        "{env}"
    );
    // Its cost spent the cap, so no new run starts.
    let next = rig.call(
        "route_run",
        json!({ "name": "ship", "scope": "project", "input": "ok" }),
        Instant::now() + Duration::from_secs(120),
    );
    assert!(
        is_error(&next) && message(&next).contains("cost cap"),
        "{next}"
    );
}

#[test]
fn issue_800_starting_ten_at_once_does_not_go_past_the_cost_cap() {
    let handed = |answer: &Value| answer["structuredContent"]["max_cost_usd"].as_f64();
    let rig = rig_with(|c| {
        c.max_cost_usd = 1.0;
        c.max_executions = 100;
        c.max_concurrent_executions = 10;
    });
    let began = Instant::now();
    let runs: Vec<Value> = (0..10)
        .map(|n| {
            let about = json!({ "name": "general", "input": "slow" });
            rig.call("driver_run", about, began + Duration::from_secs(13 * n))
        })
        .collect();
    let all: f64 = runs.iter().filter_map(handed).sum();
    assert_eq!(runs.iter().filter_map(handed).count(), 10, "{runs:?}");
    assert!((all - 1.0).abs() < 1e-9, "{all}");
    for run in &runs {
        let id = json!({ "execution": shift_id(run) });
        rig.call("execution_cancel", id, Instant::now());
    }
    for run in &runs {
        rig.until(&shift_id(run), |b| !b["exit_code"].is_null());
    }
    let next = rig.call(
        "driver_run",
        json!({ "name": "general", "input": "slow" }),
        began + Duration::from_secs(240),
    );
    let share = handed(&next).unwrap_or_default();
    assert!(
        (share - 0.1).abs() < 1e-9,
        "what was kept is free again: {next}"
    );
}

#[test]
fn issue_800_a_run_that_was_killed_counts_for_all_it_could_have_cost() {
    let rig = rig_with(|c| {
        c.max_cost_usd = 1.0;
        c.cancel_grace = Duration::from_millis(200);
    });
    let run = shift_id(&rig.start("stop"));
    rig.until(&run, |b| b["status"] == "running");
    rig.call(
        "execution_cancel",
        json!({ "execution": run }),
        Instant::now(),
    );
    let (done, _) = rig.until(&run, |b| !b["exit_code"].is_null());
    assert_eq!(done["usage"]["cost_usd"], 0.0, "{done}");
    let next = rig.start("ok");
    assert!(
        is_error(&next) && message(&next).contains(
                "the cost cap is spent ($0.00 spent, $1.00 held for a run that was killed, of $1.00, --max-cost-usd)"
            ),
        "{next}"
    );
}

#[test]
fn issue_800_a_run_gets_no_more_than_the_limit_of_the_config() {
    let rig = rig_with(|c| c.run_max_cost_usd = 0.25);
    let run = rig.start("ok");
    assert_eq!(run["structuredContent"]["max_cost_usd"], 0.25, "{run}");
}

#[test]
fn cancel_is_idempotent_and_ends_a_running_chain() {
    let rig = rig();
    let run = shift_id(&rig.start("slow"));
    rig.until(&run, |b| b["status"] == "running");
    let cancelled = rig.call(
        "execution_cancel",
        json!({ "execution": run }),
        Instant::now(),
    );
    assert_ne!(cancelled["isError"], true, "{cancelled}");
    let body = &cancelled["structuredContent"];
    assert_eq!(
        (body["status"].as_str(), body["exit_code"].as_i64()),
        (Some("cancelled"), Some(7)),
        "{body}"
    );
    // Again on the finished run: the same answer.
    let again = rig.call(
        "execution_cancel",
        json!({ "execution": run }),
        Instant::now(),
    );
    assert_eq!(again["structuredContent"]["status"], "cancelled");
    assert_eq!(again["structuredContent"]["exit_code"], 7);
    // An unknown handle is an error that says so.
    let unknown = rig.call(
        "execution_cancel",
        json!({ "execution": "run_nope" }),
        Instant::now(),
    );
    assert!(
        is_error(&unknown) && message(&unknown).contains("no run"),
        "{unknown}"
    );
}

#[test]
fn closing_the_server_cancels_live_runs_and_waits_for_them() {
    let rig = rig();
    let run = shift_id(&rig.start("slow"));
    rig.until(&run, |b| b["status"] == "running");
    let Rig {
        server,
        home,
        fake,
        rt,
    } = rig;
    let began = Instant::now();
    drop(server);
    // The child got its interrupt, wrote its end, and was waited for, inside the budget.
    assert!(
        began.elapsed() < Duration::from_secs(12),
        "{:?}",
        began.elapsed()
    );
    assert!(fake
        .parent()
        .unwrap()
        .join("session/commits.jsonl.zst")
        .exists());
    drop((home, rt));
}

#[test]
fn a_route_that_does_not_validate_or_is_hidden_starts_nothing() {
    let rig = rig();
    let call = |args: Value| rig.call("route_run", args, Instant::now());
    // Names that are not names, and a route that is not there.
    for name in ["../ship", "--cwd", "Ship", ""] {
        let r = call(json!({ "name": name, "scope": "project", "input": "ok" }));
        assert!(is_error(&r), "{name:?}: {r}");
    }
    let r = call(json!({ "name": "nothing", "scope": "project", "input": "ok" }));
    assert!(is_error(&r) && message(&r).contains("no route"), "{r}");
    // Empty input.
    let r = call(json!({ "name": "ship", "scope": "project", "input": "  " }));
    assert!(is_error(&r), "{r}");
    // A run resolves the name project first, so asking for the user scope is refused when the
    // project one is what would start.
    let r = call(json!({ "name": "ship", "scope": "user", "input": "ok" }));
    assert!(
        is_error(&r) && message(&r).contains("not in the user scope"),
        "{r}"
    );
    // A route naming a driver nobody has.
    let broken = rig.home.path().join("proj/.busfactory/routes/broken.toml");
    fs::write(
        &broken,
        "[[stop]]\ndriver = \"nobody-by-this-name\"\nprompt = \"x\"\n",
    )
    .unwrap();
    let r = call(json!({ "name": "broken", "scope": "project", "input": "ok" }));
    assert!(
        is_error(&r) && message(&r).contains("does not validate"),
        "{r}"
    );
    assert!(
        !rig.fake_dir().join("argv.txt").exists(),
        "no run was started"
    );
}

// #391: `driver_run` beside `route_run`, under the same flag and the same caps.
impl Rig {
    fn start_driver(&self, name: &str, input: &str, now: Instant) -> Value {
        self.call("driver_run", json!({ "name": name, "input": input }), now)
    }
}

#[test]
fn driver_run_is_listed_only_under_the_run_flag_and_after_route_run() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    assert!(!server.tools().iter().any(|t| t.name == "driver_run"));
    let rig = rig();
    let tools = rig.server.tools();
    let at = |n: &str| tools.iter().position(|t| t.name == n).unwrap_or(usize::MAX);
    assert_eq!(at("driver_run"), at("route_run") + 1);
    let tool = &tools[at("driver_run")];
    assert_eq!(tool.input_schema["required"], json!(["name", "input"]));
    assert_eq!(tool.input_schema["additionalProperties"], false);
}

#[test]
fn driver_run_starts_one_driver_as_a_child_with_no_prompts_and_its_input_on_stdin() {
    let rig = rig();
    let run = shift_id(&rig.start_driver("general", "ok", Instant::now()));
    let (done, _) = rig.until(&run, |b| !b["exit_code"].is_null());
    assert_eq!(done["exit_code"], 0, "{done}");
    assert_eq!(done["status"], "completed");
    let argv: Vec<String> = fs::read_to_string(rig.fake_dir().join("argv.txt"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let has = |pair: [&str; 2]| argv.windows(2).any(|w| w == pair);
    assert!(has(["--driver", "general"]), "{argv:?}");
    assert!(has(["--permission-mode", "dont-ask"]), "{argv:?}");
    assert!(has(["--allow", "bash(cargo *)"]), "{argv:?}");
    assert!(
        argv.contains(&"run".to_owned()) && !argv.contains(&"--route".to_owned()),
        "{argv:?}"
    );
    assert_eq!(argv.last().unwrap(), "-");
    let via = fs::read_to_string(rig.fake_dir().join("input-via.txt")).unwrap();
    assert_eq!(via.trim(), "stdin");
    let env = fs::read_to_string(rig.fake_dir().join("env.txt")).unwrap();
    assert!(
        !env.lines().any(|l| l.starts_with("BUSFACTORY_I_KNOW=")),
        "{env}"
    );
    assert!(
        env.lines().any(|l| l == "BUSFACTORY_MAX_COST_USD=20"),
        "{env}"
    );
}

#[test]
fn driver_run_counts_against_the_same_caps_as_route_run() {
    // --max-executions: a route run and a driver run share the count.
    let rig = rig_with(|c| {
        c.max_executions = 2;
        c.max_concurrent_executions = 2;
    });
    let t0 = Instant::now();
    shift_id(&rig.start("ok"));
    shift_id(&rig.start_driver("general", "ok", t0 + Duration::from_secs(60)));
    let third = rig.start_driver("general", "ok", t0 + Duration::from_secs(120));
    assert!(
        is_error(&third) && message(&third).contains("--max-executions"),
        "{third}"
    );

    // --max-concurrent-executions: a live driver run holds the slot a route run would take.
    let rig = rig_with(|_| {});
    let held = shift_id(&rig.start_driver("general", "stop", Instant::now()));
    let second = rig.start("ok");
    assert!(
        is_error(&second) && message(&second).contains("--max-concurrent-executions"),
        "{second}"
    );
    let again = rig.start_driver("general", "ok", Instant::now() + Duration::from_secs(60));
    assert!(
        is_error(&again) && message(&again).contains("--max-concurrent-executions"),
        "{again}"
    );
    rig.call(
        "execution_cancel",
        json!({ "execution": held }),
        Instant::now(),
    );

    // --max-cost-usd: what finished shifts spent is gone from the cap, whichever tool started them.
    let rig = rig_with(|c| c.max_cost_usd = 0.05);
    let run = shift_id(&rig.start_driver("general", "ok", Instant::now()));
    rig.until(&run, |b| !b["exit_code"].is_null());
    let next = rig.start_driver("general", "ok", Instant::now() + Duration::from_secs(60));
    assert!(
        is_error(&next) && message(&next).contains("--max-cost-usd"),
        "{next}"
    );
    let next = rig.start("ok");
    assert!(
        is_error(&next) && message(&next).contains("--max-cost-usd"),
        "{next}"
    );
}

#[test]
fn driver_run_shares_the_start_rate_limit_with_route_run() {
    let rig = rig_with(|c| {
        c.max_executions = 100;
        c.max_concurrent_executions = 100;
    });
    let t0 = Instant::now();
    for _ in 0..3 {
        assert!(!is_error(&rig.start("ok")));
    }
    for _ in 0..2 {
        assert!(!is_error(&rig.start_driver("general", "ok", t0)));
    }
    let limited = rig.start_driver("general", "ok", t0);
    assert!(
        is_error(&limited) && message(&limited).contains("rate limit"),
        "{limited}"
    );
}

#[test]
fn a_driver_that_is_not_there_or_a_bad_name_or_no_input_starts_nothing() {
    let rig = rig();
    for name in ["../general", "--cwd", "General", ""] {
        let r = rig.start_driver(name, "ok", Instant::now());
        assert!(is_error(&r), "{name:?}: {r}");
    }
    let r = rig.start_driver("nobody-by-this-name", "ok", Instant::now());
    assert!(is_error(&r) && message(&r).contains("no driver"), "{r}");
    let r = rig.start_driver("general", "  ", Instant::now());
    assert!(is_error(&r), "{r}");
    assert!(
        !rig.fake_dir().join("argv.txt").exists(),
        "no run was started"
    );
}
