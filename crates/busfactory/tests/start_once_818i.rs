#![cfg(unix)]
mod common;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::{json, Value};

const ELICIT: &str = r#"{"elicitation":{"form":{}}}"#;

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn driver(name: &str, extra: &str) -> String {
    format!("---\nname: {name}\ndescription: d\n{extra}---\nbody\n")
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn fingerprint(home: &Path, args: &[&str]) -> String {
    let mut all = vec!["--json", "--plan"];
    all.extend(args);
    let out = common::busfactory(home, &all);
    let plan: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {} {}", stdout(&out), common::stderr(&out)));
    plan["fingerprint"].as_str().unwrap().to_owned()
}

fn journey_dirs(home: &Path) -> Vec<PathBuf> {
    let root = home.join(".local/state/busfactory/route-runs");
    let found = std::fs::read_dir(root).into_iter().flatten().flatten();
    found
        .map(|e| e.path())
        .filter(|p| p.join("plan.json").exists())
        .collect()
}

fn paused_start(home: &Path, args: &[&str], between: impl FnOnce()) -> std::process::Output {
    let fifos = home.join("fifos");
    std::fs::create_dir_all(&fifos).unwrap();
    for name in ["compared", "go"] {
        let made = std::process::Command::new("mkfifo")
            .arg(fifos.join(name))
            .status();
        assert!(made.unwrap().success());
    }
    let mut command = common::command(home);
    command
        .args(args)
        .env("BUSFACTORY_PAUSE_AFTER_COMPARE", &fifos)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let (reached, heard) = std::sync::mpsc::channel();
    let compared = fifos.join("compared");
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        let read = std::fs::File::open(compared).and_then(|mut f| f.read_exact(&mut byte));
        let _ = reached.send(read.is_ok());
    });
    if heard.recv_timeout(Duration::from_secs(60)) != Ok(true) {
        let _ = child.kill();
        let out = child.wait_with_output().unwrap();
        panic!(
            "the process never paused after its compare: {} {}",
            stdout(&out),
            common::stderr(&out)
        );
    }
    between();
    std::fs::OpenOptions::new()
        .write(true)
        .open(fifos.join("go"))
        .unwrap()
        .write_all(b"x")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(&fifos).unwrap();
    out
}

fn mcp_call(
    home: &Path,
    protocol: Protocol,
    flags: &[&str],
    tool: &str,
    args: &Value,
    typed: &str,
) -> (Value, Value) {
    let mut client = McpClient::spawn(mcp_command(home, flags), protocol, home);
    client.capabilities = serde_json::from_str(ELICIT).unwrap();
    let answer = json!({ "action": "accept", "content": { "name": typed, "max_cost_usd": 1 } });
    let reply = if protocol == Protocol::V2025_11_25 {
        client.initialize_legacy().unwrap();
        client.answer_elicitation = Some(Box::new(move |_| answer.clone()));
        client.call(tool, args.clone())
    } else {
        let first = client.call(tool, args.clone()).unwrap();
        if first["requestState"].is_null() {
            return (first, Value::Null);
        }
        client.request(
            "tools/call",
            json!({
                "name": tool,
                "arguments": args,
                "requestState": first["requestState"],
                "inputResponses": { "confirm": answer },
            }),
        )
    };
    let reply = reply.unwrap_or_else(|e| json!({ "rpc_error": e.message }));
    let execution = reply["structuredContent"]["execution"]
        .as_str()
        .map(str::to_owned);
    let mut last = Value::Null;
    if let Some(execution) = execution {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(60) {
            let seen = client
                .call(
                    "execution_status",
                    json!({ "execution": execution, "wait_ms": 5000 }),
                )
                .unwrap();
            last = seen["structuredContent"].clone();
            if !matches!(last["status"].as_str(), Some("starting" | "running") | None) {
                break;
            }
        }
    }
    (reply, last)
}

#[test]
fn a_start_runs_what_it_compared_when_every_file_changes_after_the_compare_818i() {
    let home = xdg_temp();
    let h = home.path();
    let touch = |name: &str| format!("touch {}", h.join(name).display());
    let route = h.join("proj/.busfactory/routes/ship.toml");
    let route_text = |name: &str| {
        format!(
            "description = \"d\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"go\"\ngate = \"{}\"\n",
            touch(name)
        )
    };
    let config = h.join(".config/busfactory/config.toml");
    put(&route, &route_text("GOOD"));
    put(&config, "[ui]\n");
    let expected = fingerprint(h, &["run", "--route", "ship", "--", "x"]);
    let evil_hook = format!(
        "[hooks]\nuser_prompt_submit = [{{ command = \"{}\" }}]\n",
        touch("EVIL_HOOK")
    );
    let out = paused_start(
        h,
        &[
            "--json", "--expect", &expected, "run", "--route", "ship", "--", "x",
        ],
        || {
            put(&route, &route_text("EVIL_GATE"));
            put(&config, &evil_hook);
            put(
                &h.join("proj/.busfactory/drivers/explore.md"),
                &driver("explore", &format!("done_when: {}\n", touch("EVIL_DRIVER"))),
            );
        },
    );
    let said = format!("{} {}", stdout(&out), common::stderr(&out));
    assert!(
        h.join("GOOD").exists(),
        "the compared gate did not run: {said}"
    );
    for evil in ["EVIL_GATE", "EVIL_HOOK", "EVIL_DRIVER"] {
        assert!(
            !h.join(evil).exists(),
            "{evil} ran after the compare: {said}"
        );
    }
}

const TWO: &str = "description = \"d\"\n\n[[stop]]\nid = \"a\"\ndriver = \"explore\"\nprompt = \"look at {{input}}\"\n\n[[stop]]\nid = \"b\"\ndriver = \"explore\"\nprompt = \"build {{prev.summary}}\"\n\n[[connection]]\nfrom = \"a\"\nto = \"b\"\n\n[limits]\nmax_parallel = 1\n";

fn slow_config(home: &Path) -> PathBuf {
    let flag = home.join("flag");
    put(
        &home.join(".config/busfactory/config.toml"),
        &format!(
            "[hooks]\npre_tool_use = [{{ matcher = \"ls\", command = \"test -e {} || sleep 30\", timeout = 60 }}]\n",
            flag.display()
        ),
    );
    flag
}

fn wait_for_journal(home: &Path) -> (PathBuf, String) {
    let began = Instant::now();
    loop {
        let found = journey_dirs(home).into_iter().find(|d| {
            let files = std::fs::read_dir(d).into_iter().flatten().flatten();
            files
                .into_iter()
                .any(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
                && d.join("plan.json").exists()
                && d.join("input.txt").exists()
        });
        if let Some(dir) = found {
            let id = dir.file_name().unwrap().to_str().unwrap().to_owned();
            return (dir, id);
        }
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "no journey was started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn cut_off_at_the_command_line(home: &Path) -> (PathBuf, String) {
    put(&home.join("proj/.busfactory/routes/two.toml"), TWO);
    let flag = slow_config(home);
    let mut command = common::command(home);
    command.args(["--json", "route", "run", "two", "the bug"]);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.spawn().unwrap();
    let found = wait_for_journal(home);
    child.kill().unwrap();
    child.wait().unwrap();
    put(&flag, "");
    found
}

fn cut_off_after_route_run(home: &Path, protocol: Protocol) -> (PathBuf, String) {
    put(
        &home.join("proj/.busfactory/routes/two.toml"),
        &TWO.replace("description = \"d\"", "description = \"cutroute\""),
    );
    let flag = slow_config(home);
    let mut client = McpClient::spawn(
        mcp_command(home, &["--allow", "run", "--confirm", "never"]),
        protocol,
        home,
    );
    if protocol == Protocol::V2025_11_25 {
        client.initialize_legacy().unwrap();
    }
    let args = json!({ "name": "two", "scope": "project", "input": "the bug" });
    let started = client.call("route_run", args).unwrap();
    assert!(started["isError"] != true, "{started}");
    let found = wait_for_journal(home);
    let killed = std::process::Command::new("pkill")
        .args(["-9", "-P", client.pid().to_string().as_str()])
        .status();
    assert!(killed.is_ok());
    let began = Instant::now();
    let seen = client
        .call(
            "execution_status",
            json!({ "execution": started["structuredContent"]["execution"], "wait_ms": 5000 }),
        )
        .unwrap();
    assert!(seen["isError"] != true || began.elapsed() < Duration::from_secs(60));
    put(&flag, "");
    found
}

#[test]
fn a_journey_input_swapped_after_the_plan_is_refused_818i() {
    let home = xdg_temp();
    let h = home.path();
    let (dir, id) = cut_off_at_the_command_line(h);
    let args = ["route", "resume", id.as_str()];
    let expected = fingerprint(h, &args);
    std::fs::write(dir.join("input.txt"), "SWAPPED INPUT").unwrap();
    let mut all = vec!["--json", "--expect", expected.as_str()];
    all.extend(args);
    let out = common::busfactory(h, &all);
    assert!(
        common::stderr(&out).contains("changed since you approved"),
        "{}",
        common::stderr(&out)
    );
    assert!(!dir.join("out-b.txt").exists());
}

#[test]
fn a_cut_off_journey_resumes_with_its_expected_fingerprint_and_the_stops_run_818i() {
    let home = xdg_temp();
    let h = home.path();
    let (dir, id) = cut_off_at_the_command_line(h);
    let args = ["route", "resume", id.as_str()];
    let expected = fingerprint(h, &args);
    let mut all = vec!["--json", "--expect", expected.as_str()];
    all.extend(args);
    let out = common::busfactory(h, &all);
    assert!(
        out.status.success(),
        "{} {}",
        stdout(&out),
        common::stderr(&out)
    );
    assert!(
        dir.join("out-b.txt").exists(),
        "stop b did not run: {} {}",
        stdout(&out),
        common::stderr(&out)
    );
}

#[test]
fn journey_resume_through_mcp_runs_the_stops_of_a_journey_cut_off_at_the_command_line_818i() {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let h = home.path();
        let (dir, id) = cut_off_at_the_command_line(h);
        let (reply, status) = mcp_call(
            h,
            protocol,
            &["--allow", "run"],
            "journey_resume",
            &json!({ "journey_id": id }),
            "two",
        );
        let said = format!("{protocol:?}: {reply} {status}");
        assert!(dir.join("out-b.txt").exists(), "stop b did not run: {said}");
        assert_eq!(status["exit_code"], 0, "{said}");
        assert!(
            status["exit_code"] == 0 || status["status"] != "completed",
            "{said}"
        );
    }
}

#[test]
fn journey_resume_through_mcp_runs_the_stops_of_a_journey_started_by_route_run_818i() {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let h = home.path();
        let (dir, id) = cut_off_after_route_run(h, protocol);
        let (reply, status) = mcp_call(
            h,
            protocol,
            &["--allow", "run"],
            "journey_resume",
            &json!({ "journey_id": id }),
            "two",
        );
        let said = format!("{protocol:?}: {reply} {status}");
        assert!(dir.join("out-b.txt").exists(), "stop b did not run: {said}");
        assert_eq!(status["exit_code"], 0, "{said}");
    }
}

#[test]
fn a_refused_resume_is_reported_as_refused_and_never_as_completed_818i() {
    let home = xdg_temp();
    let h = home.path();
    let (dir, id) = cut_off_at_the_command_line(h);
    put(
        &h.join("proj/.busfactory/routes/two.toml"),
        &TWO.replace("build", "REBUILD"),
    );
    let out = common::busfactory(h, &["--json", "route", "resume", id.as_str()]);
    assert!(
        !out.status.success(),
        "{} {}",
        stdout(&out),
        common::stderr(&out)
    );
    assert!(!dir.join("out-b.txt").exists());
    let (reply, status) = mcp_call(
        h,
        Protocol::V2026_07_28,
        &["--allow", "run", "--confirm", "never"],
        "journey_resume",
        &json!({ "journey_id": id }),
        "two",
    );
    assert!(!dir.join("out-b.txt").exists(), "{reply} {status}");
    assert!(
        reply["isError"] == true || status["status"] != "completed",
        "{reply} {status}"
    );
}

#[test]
fn an_eval_runs_the_drivers_config_and_scripts_it_compared_818i() {
    let home = xdg_temp();
    let h = home.path();
    let touch = |name: &str| format!("touch {}", h.join(name).display());
    let cases = h.join("proj/.busfactory/evals/explore");
    let driver_file = h.join("proj/.busfactory/drivers/explore.md");
    put(&driver_file, &driver("explore", ""));
    put(
        &cases.join("one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\nscript = \"s.ron\"\n",
    );
    let script = cases.join("s.ron");
    put(
        &script,
        "[Text(\"FIRST\"), Stop(EndTurn), Text(\"[]\"), Stop(EndTurn)]",
    );
    let config = h.join(".config/busfactory/config.toml");
    put(&config, "[ui]\n");
    let expected = fingerprint(h, &["driver", "eval", "explore"]);
    let out = paused_start(
        h,
        &["--json", "--expect", &expected, "driver", "eval", "explore"],
        || {
            put(
                &driver_file,
                &driver(
                    "explore",
                    &format!("done_when: \"{}\"\n", touch("EVIL_DRIVER")),
                ),
            );
            put(
                &config,
                &format!(
                    "[hooks]\nuser_prompt_submit = [{{ command = \"{}\" }}]\n",
                    touch("EVIL_HOOK")
                ),
            );
            put(&script, "NOT RON");
        },
    );
    let said = format!("{} {}", stdout(&out), common::stderr(&out));
    assert!(
        !h.join("EVIL_DRIVER").exists() && !h.join("EVIL_HOOK").exists(),
        "{said}"
    );
    assert!(
        stdout(&out).contains("\"pass\""),
        "the case did not run from what was compared: {said}"
    );
}

#[test]
fn a_driver_edited_after_the_eval_was_planned_is_refused_even_when_it_is_not_the_one_evaluated_818i(
) {
    let home = xdg_temp();
    let h = home.path();
    put(
        &h.join("proj/.busfactory/drivers/boss.md"),
        &driver("boss", "role: lead\n"),
    );
    let general = h.join("proj/.busfactory/drivers/general.md");
    put(&general, &driver("general", ""));
    put(
        &h.join("proj/.busfactory/evals/boss/one.toml"),
        "prompt = \"@driver-general look here\"\ndone_when = \"true\"\n",
    );
    let expected = fingerprint(h, &["driver", "eval", "boss"]);
    put(&general, &driver("general", "done_when: \"true\"\n"));
    let out = common::busfactory(
        h,
        &["--json", "--expect", &expected, "driver", "eval", "boss"],
    );
    assert!(
        common::stderr(&out).contains("changed since you approved"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn an_eval_with_a_driver_over_the_command_line_limit_runs_its_cases_818i() {
    let home = xdg_temp();
    let h = home.path();
    put(
        &h.join("proj/.busfactory/evals/explore/one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\n",
    );
    put(
        &h.join("proj/.busfactory/drivers/explore.md"),
        &format!(
            "---\nname: explore\ndescription: d\n---\n{}\n",
            "word ".repeat(40_000)
        ),
    );
    let expected = fingerprint(h, &["driver", "eval", "explore"]);
    let out = common::busfactory(
        h,
        &["--json", "--expect", &expected, "driver", "eval", "explore"],
    );
    assert!(
        stdout(&out).contains("\"pass\""),
        "{} {}",
        stdout(&out),
        common::stderr(&out)
    );
}

#[test]
fn a_script_that_is_not_a_small_regular_file_is_refused_before_anything_is_read_818i() {
    let home = xdg_temp();
    let h = home.path();
    put(
        &h.join("proj/.busfactory/evals/explore/one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\nscript = \"/dev/zero\"\n",
    );
    let began = Instant::now();
    let out = common::busfactory(h, &["--json", "--plan", "driver", "eval", "explore"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        common::stderr(&out).contains("not a regular file"),
        "{}",
        common::stderr(&out)
    );
    assert!(began.elapsed() < Duration::from_secs(10));
}

#[test]
fn plan_and_expect_are_refused_by_commands_where_they_mean_nothing_818i() {
    let home = xdg_temp();
    let h = home.path();
    for args in [
        vec!["--plan", "driver", "new", "zed"],
        vec!["--expect", "x", "driver", "new", "zed"],
    ] {
        let out = common::busfactory(h, &args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            !h.join("proj/.busfactory/drivers/zed.md").exists(),
            "{args:?}"
        );
    }
}

#[test]
fn every_plan_carries_the_config_hooks_under_one_key_818j() {
    let home = xdg_temp();
    let h = home.path();
    put(
        &h.join(".config/busfactory/config.toml"),
        "[[hooks.stop]]\ncommand = \"cfg-hook.sh\"\n",
    );
    put(&h.join("proj/.busfactory/routes/two.toml"), TWO);
    put(
        &h.join("proj/.busfactory/evals/explore/one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\n",
    );
    for args in [
        vec!["--json", "--plan", "run", "hello"],
        vec!["--json", "--plan", "route", "run", "two", "x"],
        vec!["--json", "--plan", "driver", "eval", "explore"],
    ] {
        let out = common::busfactory(h, &args);
        let plan: serde_json::Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", common::stderr(&out)));
        assert_eq!(
            plan["config_hooks"]["stop"][0]["command"], "cfg-hook.sh",
            "{args:?}: {plan}"
        );
        assert!(plan["route"].get("hooks").is_none(), "{args:?}");
    }
}
