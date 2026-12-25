//! #500: how a route's work is spread over its stops and drivers, asked for over MCP.
//! `route_plan` and `execution_status` carry a `distribution` object, and `route_show_in_session`
//! (behind `--allow present`) puts the tree and the numbers on a read-only panel of the session and
//! returns the same numbers as data. What `execution_status` does not report (the attached session or the
//! host a stop runs on) is not on the panel either.
#![cfg(unix)]

mod common;

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::{compile, plan_hash};
use busfactory_core::route::durable::{Input, Run};
use busfactory_core::route::sched::Outcome;
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use busfactory_mcp::{Caps, SessionLink, ShiftConfig};
use serde_json::{json, Value};

const SESSION: &str = "01JCABCDEF0123456789XYZABC";
const FAN_OUT: &str = include_str!("../../../fixtures/routes/graph/fan-out.toml");
const LANES: &str = include_str!("../../../fixtures/routes/distribution/lanes-32.toml");
const POOL: &str = include_str!("../../../fixtures/routes/attached/pool-fanout.toml");

/// A session with `attached` driver sessions attached to it: it says so to a status read and takes
/// every other request, which it keeps.
struct Fake {
    attached: u64,
    /// The `attached_queue` the session's status carries: which session holds each attached stop.
    queue: Vec<Value>,
    sent: Mutex<Vec<Value>>,
}

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": [{"id": SESSION}]}))
    }
    fn target(&self) -> Result<String, String> {
        Ok(SESSION.into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        match request["op"].as_str() {
            Some("capabilities") => Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            ),
            Some("status") => Ok(
                json!({"attached_sessions": self.attached, "attached_capacity": self.attached, "attached_queue": self.queue}),
            ),
            Some("attached_journey_status") => Err("no run".into()),
            _ => {
                self.sent.lock().unwrap().push(request);
                Ok(json!({"accepted": true}))
            }
        }
    }
}

fn fake(attached: u64) -> Arc<Fake> {
    Arc::new(Fake {
        attached,
        queue: Vec::new(),
        sent: Mutex::default(),
    })
}

/// A server with `flags` allowed, the routes of the fixtures in the project, and `link` as its session.
fn server(flags: &[&str], link: Arc<Fake>) -> (busfactory_mcp::Server, busfactory_testkit::Xdg) {
    let mut caps = Caps::default();
    for f in flags {
        caps.allow(f).unwrap();
    }
    let (s, home) = common::server(caps, Redactor::new());
    let dir = home.path().join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    let pool = format!("{POOL}\n[limits]\nmax_parallel = 2\n");
    for (name, text) in [
        ("fan-out", FAN_OUT),
        ("lanes-32", LANES),
        ("pool-fanout", pool.as_str()),
    ] {
        fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }
    (s.with_session(link), home)
}

fn call(s: &busfactory_mcp::Server, tool: &str, args: Value) -> Result<Value, rmcp::ErrorData> {
    let r = s.call(None, tool, args.as_object().cloned(), Instant::now())?;
    assert_ne!(r.is_error, Some(true), "{tool}: {r:?}");
    Ok(r.structured_content.expect("structured content"))
}

/// Fails when `answer` has a key the tool's output schema does not declare: a client that validates
/// structured content against the schema rejects such an answer.
fn undeclared_in_schema(s: &busfactory_mcp::Server, tool: &str, answer: &Value) {
    let tools = s.tools();
    let listed = tools
        .iter()
        .find(|t| t.name == tool)
        .expect("the tool is listed");
    let schema = serde_json::to_value(listed).unwrap()["outputSchema"].clone();
    let mut out = Vec::new();
    common::undeclared(&schema, answer, "", &mut out);
    assert!(
        out.is_empty(),
        "{tool} returns {answer} but does not declare {out:?}"
    );
}

fn rows(panel: &Value) -> Vec<Vec<String>> {
    panel["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

#[test]
fn j500_route_plan_pins_the_distribution_of_the_fan_out_fixture() {
    let (s, _home) = server(&[], fake(0));
    let plan = call(&s, "route_plan", json!({ "name": "fan-out" })).unwrap();
    let d = &plan["distribution"];
    assert_eq!(d["stops"], 4, "{d}");
    assert_eq!(
        d["drivers"],
        json!({ "explore": 1, "general": 1, "plan": 1, "search": 1 }),
        "{d}"
    );
    assert_eq!(d["runtimes"], json!({ "busfactory": 4 }), "{d}");
    let in_models: u64 = d["models"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n.as_u64().unwrap())
        .sum();
    assert_eq!(
        in_models, 4,
        "every stop has a model, or says it has none: {d}"
    );
    // code and tests are the widest level, and max_parallel = 2 lets both run at once.
    assert_eq!(
        d["widest_level"],
        json!({ "level": 1, "stops": 2, "at_once": 2, "capped_by": null }),
        "{d}"
    );
    // build loops back to plan, so every stop is read by one that comes after it.
    assert_eq!(
        d["leaves_unread"],
        json!({ "count": 0, "stops": [] }),
        "{d}"
    );
    assert_eq!(d["critical_path"], json!(["plan", "code", "build"]), "{d}");
    assert!(
        d["attached_sessions"].is_null(),
        "no attached stop, nothing to count: {d}"
    );
    // The numbers are read off the plan: they are not part of its hash.
    assert_eq!(plan["plan_hash"], plan_hash(&plan));
    let text = FAN_OUT;
    let wf = Route::parse("fan-out", text).unwrap();
    let drivers = discover(None, &_home.path().join("proj"), None, &[], &[])
        .unwrap()
        .drivers;
    let direct = compile(&wf, text, &drivers, &Redactor::new()).unwrap();
    assert_eq!(plan["plan_hash"], direct["plan_hash"]);
}

#[test]
fn j500_route_plan_counts_the_attached_sessions_it_needs_against_the_ones_attached() {
    let (s, _home) = server(&[], fake(1));
    let d =
        call(&s, "route_plan", json!({ "name": "pool-fanout" })).unwrap()["distribution"].clone();
    assert_eq!(
        d["runtimes"],
        json!({ "attached": 4, "busfactory": 1 }),
        "{d}"
    );
    // four lanes at the widest level, two run at once under max_parallel = 2.
    assert_eq!(
        d["widest_level"],
        json!({ "level": 1, "stops": 4, "at_once": 2, "capped_by": "max_parallel" }),
        "{d}"
    );
    assert_eq!(
        d["attached_sessions"],
        json!({ "needed": 2, "attached": 1, "short_by": 1 }),
        "{d}"
    );
}

#[test]
fn j500_a_32_stop_route_shows_as_a_tree_with_the_lanes_collapsed_and_the_summary_matches() {
    let link = fake(0);
    let (s, _home) = server(&["present"], link.clone());
    let answer = call(&s, "route_show_in_session", json!({ "name": "lanes-32" })).unwrap();
    let sent = link.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let panel = &sent[0];
    assert_eq!(
        panel["op"], "present",
        "the same read-only panel as session_present: {panel}"
    );
    assert_eq!(panel["title"], "route lanes-32");
    let tree = rows(panel);
    let stops: Vec<&str> = tree.iter().map(|r| r[0].trim()).collect();
    assert_eq!(
        stops,
        [
            "start",
            "lane01h to lane13s: 26 stops, one runs per lane",
            "join",
            "review",
            "notes",
            "report",
            "sign-off"
        ],
        "32 stops in 7 rows: {tree:?}"
    );
    // The critical path runs through the first lane, and it is marked.
    let marked: Vec<&str> = tree
        .iter()
        .filter(|r| r[6] == "*")
        .map(|r| r[0].trim())
        .collect();
    assert_eq!(marked[0], "start");
    assert!(
        marked.contains(&"sign-off") && !marked.contains(&"notes"),
        "{marked:?}"
    );
    // The summary counts match the plan.
    let message = panel["message"].as_str().unwrap();
    for line in [
        "32 stops. Per driver: explore 13, general 2, plan 3, search 14.",
        "Widest level: 13 stops, 6 run at once (capped by max_parallel).",
        "Leaves nobody reads: 1.",
    ] {
        assert!(message.contains(line), "{line} is not in {message}");
    }
    // The call returns the same numbers as route_plan, as data.
    let plan = call(&s, "route_plan", json!({ "name": "lanes-32" })).unwrap();
    assert_eq!(answer["distribution"], plan["distribution"]);
    assert_eq!(plan["distribution"]["stops"], 32);
}

#[test]
fn j500_the_call_is_refused_with_the_command_that_switches_panels_on_when_present_is_off() {
    let link = fake(0);
    let (s, _home) = server(&["session-status"], link.clone());
    let e = call(&s, "route_show_in_session", json!({ "name": "lanes-32" })).unwrap_err();
    assert_eq!(e.code.0, -32602);
    assert!(e.message.contains("/mcp allow present"), "{}", e.message);
    assert!(
        link.sent.lock().unwrap().is_empty(),
        "nothing reached the screen"
    );
    let names: Vec<String> = s.tools().iter().map(|t| t.name.to_string()).collect();
    assert!(
        !names.contains(&"route_show_in_session".to_owned()),
        "{names:?}"
    );
    // It is listed, and only listed, with present.
    let (on, _h) = server(&["present"], fake(0));
    assert!(on.tools().iter().any(|t| t.name == "route_show_in_session"));
}

#[test]
fn j500_an_unknown_route_or_run_is_said_and_nothing_is_shown() {
    let link = fake(0);
    let (s, _home) = server(&["present", "run"], link.clone());
    for args in [
        json!({ "name": "nope" }),
        json!({ "name": "fan-out", "journey": "nope" }),
    ] {
        let r = s
            .call(
                None,
                "route_show_in_session",
                args.as_object().cloned(),
                Instant::now(),
            )
            .unwrap();
        assert_eq!(r.is_error, Some(true), "{r:?}");
    }
    assert!(link.sent.lock().unwrap().is_empty());
}

/// A run handle the server gave out for a stand-in child, whose journal (of `text`, with the stops
/// in `done` finished and the next ones started) the scheduler keeps in the run's directory.
fn live_journey(
    text: &str,
    done: &[&str],
    link: Arc<Fake>,
) -> (
    busfactory_mcp::Server,
    busfactory_testkit::Xdg,
    String,
    tokio::runtime::Runtime,
    Run,
) {
    let (server, home) = server(&["present", "run"], link);
    let wf = Route::parse("x", text).unwrap();
    let drivers = discover(None, &home.path().join("proj"), None, &[], &[])
        .unwrap()
        .drivers;
    let plan = compile(&wf, text, &drivers, &Redactor::new()).unwrap();
    let mut journal = Run::create(&home.paths.state.join("route-runs"), &plan).unwrap();
    let dir = home
        .paths
        .state
        .join("route-runs")
        .join(journal.journey_id().to_string());
    let fake_dir = home.path().join("fake");
    fs::create_dir_all(&fake_dir).unwrap();
    let script = "#!/bin/sh\n[ \"$1\" = --busfactory-fake-probe ] && exit 0\ncat > /dev/null\necho $$ > \"PID\"\necho '{\"type\":\"ShiftStarted\",\"run\":\"L1\",\"driver\":\"lead\"}'\nwhile :; do sleep 0.1; done\n"
        .replace("PID", dir.join("pid").to_str().unwrap());
    let exe = fake_dir.join("busfactory");
    fs::write(&exe, script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = ShiftConfig::new(exe, 20.0);
    cfg.max_executions = 100;
    cfg.max_concurrent_executions = 3;
    let server = server.with_runs(cfg);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = rt
        .block_on(
            server.call_async(
                None,
                None,
                "route_run",
                json!({ "name": "fan-out", "scope": "project", "input": "x" })
                    .as_object()
                    .cloned(),
                Instant::now(),
            ),
        )
        .unwrap();
    let run = started.structured_content.unwrap()["execution"]
        .as_str()
        .unwrap()
        .to_owned();
    for stop in wf.stops.iter().enumerate().map(|(i, _)| wf.key(i)) {
        journal
            .apply(Input::SetAccount {
                stop: stop.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            })
            .unwrap();
    }
    journal.apply(Input::Advance).unwrap();
    for key in done {
        journal
            .apply(Input::Report {
                stop: (*key).into(),
                outcome: Outcome::Completed {
                    artifact_valid: true,
                },
            })
            .unwrap();
        journal.apply(Input::Advance).unwrap();
    }
    (server, home, run, rt, journal)
}

#[test]
fn j500_a_live_run_on_two_attached_sessions_shows_each_stops_state_and_run_status_has_the_numbers()
{
    let link = fake(2);
    let (s, _home, run, rt, _journal) = live_journey(
        &format!("{POOL}\n[limits]\nmax_parallel = 2\n"),
        &["split"],
        link.clone(),
    );
    let until = Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        let r = rt
            .block_on(
                s.call_async(
                    None,
                    None,
                    "execution_status",
                    json!({ "execution": run, "wait_ms": 300 })
                        .as_object()
                        .cloned(),
                    Instant::now(),
                ),
            )
            .unwrap();
        let body = r.structured_content.unwrap();
        if body["route_scheduler"]["stops"].is_array() || Instant::now() > until {
            break body;
        }
    };
    undeclared_in_schema(&s, "execution_status", &status);
    let d = &status["distribution"];
    assert_eq!(d["stops"], 5, "{status}");
    assert_eq!(d["widest_level"]["at_once"], 2, "{status}");
    assert_eq!(
        status["route_scheduler"]["running"],
        json!(["lane-a", "lane-b"]),
        "{status}"
    );
    let answer = rt
        .block_on(
            s.call_async(
                None,
                None,
                "route_show_in_session",
                json!({ "name": "pool-fanout", "journey": run })
                    .as_object()
                    .cloned(),
                Instant::now(),
            ),
        )
        .unwrap();
    assert_ne!(answer.is_error, Some(true), "{answer:?}");
    let sent = link.sent.lock().unwrap().clone();
    let tree = rows(&sent[0]);
    let state = |key: &str| {
        tree.iter()
            .find(|r| r[0].trim() == key)
            .unwrap_or_else(|| panic!("no {key} in {tree:?}"))[7]
            .clone()
    };
    assert_eq!(state("split"), "done");
    assert_eq!(state("lane-a"), "running");
    assert_eq!(state("lane-b"), "running");
    assert_eq!(state("lane-c"), "queued");
    assert_eq!(state("lane-d"), "queued");
    let message = sent[0]["message"].as_str().unwrap();
    assert!(
        message.contains("Attached sessions: needs 2, 2 attached."),
        "{message}"
    );
    assert!(
        message.contains("not reported by execution_status"),
        "what it cannot say is said: {message}"
    );
    assert_eq!(
        answer.structured_content.unwrap()["distribution"],
        status["distribution"]
    );
    // A run of another route is not shown as this one.
    let r = rt
        .block_on(
            s.call_async(
                None,
                None,
                "route_show_in_session",
                json!({ "name": "fan-out", "journey": run })
                    .as_object()
                    .cloned(),
                Instant::now(),
            ),
        )
        .unwrap();
    assert_eq!(r.is_error, Some(true), "{r:?}");
}

/// #518: the present request also carries what the screen draws as a diagram.
#[test]
fn j518_the_present_request_carries_the_diagram_and_a_runs_states() {
    let link = fake(0);
    let (s, _home) = server(&["present"], link.clone());
    call(&s, "route_show_in_session", json!({ "name": "lanes-32" })).unwrap();
    let flow = link.sent.lock().unwrap()[0]["flow"].clone();
    assert_eq!(flow["name"], "lanes-32", "{flow}");
    assert_eq!(flow["stops"].as_array().unwrap().len(), 32, "{flow}");
    assert!(!flow["groups"].as_array().unwrap().is_empty(), "{flow}");
    assert!(flow["stops"][0]["status"].is_null(), "{flow}");

    let link = Arc::new(Fake {
        attached: 2,
        queue: vec![
            json!({"stop": "explore", "state": "running", "session": "workspace-a", "attempts": 1}),
        ],
        sent: Mutex::default(),
    });
    let (s, _home, run, rt, _journal) = live_journey(
        &format!("{POOL}\n[limits]\nmax_parallel = 2\n"),
        &["split"],
        link.clone(),
    );
    let ask = |tool: &str, args: Value| {
        rt.block_on(s.call_async(None, None, tool, args.as_object().cloned(), Instant::now()))
            .unwrap()
    };
    let until = Instant::now() + std::time::Duration::from_secs(10);
    while !ask(
        "execution_status",
        json!({ "execution": run, "wait_ms": 300 }),
    )
    .structured_content
    .unwrap()["route_scheduler"]["stops"]
        .is_array()
        && Instant::now() < until
    {}
    ask(
        "route_show_in_session",
        json!({ "name": "pool-fanout", "journey": run }),
    );
    let flow = link.sent.lock().unwrap()[0]["flow"].clone();
    assert!(flow["journey"].is_string(), "{flow}");
    let stop = |key: &str| {
        flow["stops"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == key)
            .unwrap()
            .clone()
    };
    assert_eq!(stop("split")["status"], "done", "{flow}");
    assert_eq!(stop("lane-a")["status"], "running", "{flow}");
    assert_eq!(stop("lane-a")["session"], "workspace-a", "{flow}");
}

#[test]
fn j500_a_running_attached_stop_names_the_session_it_is_on_in_run_status_and_on_the_panel() {
    let link = Arc::new(Fake {
        attached: 2,
        queue: vec![
            json!({"stop": "explore", "state": "running", "session": "workspace-a", "attempts": 1}),
            json!({"stop": "explore", "state": "running", "session": "workspace-b", "attempts": 1}),
            json!({"stop": "explore", "state": "queued", "session": null, "attempts": 0}),
        ],
        sent: Mutex::default(),
    });
    let (s, _home, run, rt, _journal) = live_journey(
        &format!("{POOL}\n[limits]\nmax_parallel = 2\n"),
        &["split"],
        link.clone(),
    );
    let ask = |tool: &str, args: Value| {
        rt.block_on(s.call_async(None, None, tool, args.as_object().cloned(), Instant::now()))
            .unwrap()
    };
    let until = Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        let body = ask(
            "execution_status",
            json!({ "execution": run, "wait_ms": 300 }),
        )
        .structured_content
        .unwrap();
        if body["route_scheduler"]["stops"].is_array() || Instant::now() > until {
            break body;
        }
    };
    undeclared_in_schema(&s, "execution_status", &status);
    let stops = status["route_scheduler"]["stops"].as_array().unwrap();
    let session = |key: &str| {
        stops
            .iter()
            .find(|r| r["stop"] == key)
            .unwrap_or_else(|| panic!("no {key}: {status}"))["session"]
            .clone()
    };
    assert_eq!(session("lane-a"), "workspace-a", "{status}");
    assert_eq!(session("lane-b"), "workspace-b", "{status}");
    // A stop that is not running has no session yet, and a stop that is not attached never has one.
    assert!(session("lane-c").is_null(), "{status}");
    assert!(session("split").is_null(), "{status}");
    let shown = ask(
        "route_show_in_session",
        json!({ "name": "pool-fanout", "journey": run }),
    );
    assert_ne!(shown.is_error, Some(true), "{shown:?}");
    let sent = link.sent.lock().unwrap().clone();
    let tree = rows(&sent[0]);
    let state = |key: &str| tree.iter().find(|r| r[0].trim() == key).unwrap()[7].clone();
    assert_eq!(state("lane-a"), "running on workspace-a");
    assert_eq!(state("lane-b"), "running on workspace-b");
    assert_eq!(state("lane-c"), "queued");
    let message = sent[0]["message"].as_str().unwrap();
    assert!(
        message.contains("not reported by execution_status"),
        "the host is still said to be unknown: {message}"
    );
}

/// #528: the pin argument rides on the diagram the screen draws; without it nothing is pinned.
#[test]
fn pin_528_the_pin_argument_marks_the_diagram_and_defaults_off() {
    let link = fake(0);
    let (s, _home) = server(&["present"], link.clone());
    let tool = s
        .tools()
        .into_iter()
        .find(|t| t.name == "route_show_in_session")
        .unwrap();
    assert_eq!(tool.input_schema["properties"]["pin"]["type"], "boolean");
    assert!(!tool.input_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "pin"));
    call(&s, "route_show_in_session", json!({ "name": "lanes-32" })).unwrap();
    call(
        &s,
        "route_show_in_session",
        json!({ "name": "lanes-32", "pin": false }),
    )
    .unwrap();
    call(
        &s,
        "route_show_in_session",
        json!({ "name": "lanes-32", "pin": true }),
    )
    .unwrap();
    let sent = link.sent.lock().unwrap().clone();
    assert_ne!(sent[0]["flow"]["pin"], true, "{}", sent[0]["flow"]);
    assert_ne!(sent[1]["flow"]["pin"], true, "{}", sent[1]["flow"]);
    assert_eq!(sent[2]["flow"]["pin"], true, "{}", sent[2]["flow"]);
    // A pin that is not a boolean is refused before anything reaches the screen.
    let bad = call(
        &s,
        "route_show_in_session",
        json!({ "name": "lanes-32", "pin": "yes" }),
    );
    assert!(bad.is_err(), "{bad:?}");
    assert_eq!(link.sent.lock().unwrap().len(), 3);
}
