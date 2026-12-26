//! #799 part 4: the MCP tools for runs replay, compare, repro and rerun, session log, replay,
//! resume and export, driver validate and eval, skill validate, and config edit. Each one answers
//! with what the command prints under --json, and a refusal changes nothing.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use busfactory_testkit::xdg_temp;
use common::mcp_client::{McpClient, Protocol};
use common::{busfactory, stderr};
use serde_json::{json, Value};

const READ_TOOLS: [&str; 9] = [
    "recorded_runs_replay",
    "recorded_runs_compare",
    "recorded_runs_repro",
    "recorded_runs_rerun",
    "saved_session_log",
    "saved_session_replay",
    "saved_session_resume",
    "driver_validate",
    "skill_validate",
];

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-code/traces-284")
}

fn state(home: &Path) -> PathBuf {
    home.join(".local/state/busfactory")
}

fn config_file(home: &Path) -> PathBuf {
    home.join(".config/busfactory/config.toml")
}

fn copy_traces(home: &Path) {
    for run in ["06-basic", "07-deleg"] {
        let to = state(home).join("traces").join(run);
        fs::create_dir_all(&to).unwrap();
        for entry in fs::read_dir(fixtures().join(run)).unwrap().flatten() {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

fn cli(home: &Path, args: &[&str]) -> std::process::Output {
    busfactory(home, args)
}

fn cli_json(home: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--json"];
    all.extend_from_slice(args);
    let out = cli(home, &all);
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{args:?}: {e}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            stderr(&out)
        )
    })
}

fn session(home: &Path) -> String {
    let out = cli(
        home,
        &["run", "--json", "--driver", "explore", "map the repo"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .next_back()
        .unwrap()["session"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn answer(client: &mut McpClient, tool: &str, args: Value) -> Value {
    let r = client
        .call(tool, args)
        .unwrap_or_else(|e| panic!("{tool}: {e:?}"));
    assert_ne!(r["isError"], true, "{tool}: {r}");
    r["structuredContent"].clone()
}

fn refusal(client: &mut McpClient, tool: &str, args: Value) -> String {
    let r = client
        .call(tool, args)
        .unwrap_or_else(|e| panic!("{tool}: {e:?}"));
    assert_eq!(r["isError"], true, "{tool}: {r}");
    r["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == "logs") {
            continue;
        }
        if path.is_dir() {
            found.extend(tree(&path));
        } else {
            found.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

#[test]
fn the_read_tools_are_listed_by_default_and_the_two_that_act_are_not() {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let mut client = McpClient::start(home.path(), protocol, &[]);
        let listed = client.list_tools();
        for name in READ_TOOLS {
            let tool = listed
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("{protocol:?}: {name} is not listed"));
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
        }
        for name in ["driver_eval", "config_edit", "saved_session_export"] {
            assert!(
                !listed.iter().any(|t| t["name"] == name),
                "{protocol:?}: {name} is listed"
            );
            let e = client
                .call(name, json!({}))
                .expect_err("a tool that is off");
            assert_eq!(e.code, -32602, "{name}");
        }
        client.finish();

        let mut client = McpClient::start(
            home.path(),
            protocol,
            &[
                "--allow",
                "driver-eval",
                "--allow",
                "config-edit",
                "--allow",
                "session-transcript",
            ],
        );
        let listed = client.list_tools();
        for name in ["driver_eval", "config_edit", "saved_session_export"] {
            let tool = listed
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| {
                    panic!("{protocol:?}: {name} is not listed with its capability")
                });
            assert_eq!(
                tool["annotations"]["readOnlyHint"],
                name == "saved_session_export",
                "{name}"
            );
        }
        client.finish();
    }
}

#[test]
fn the_new_capabilities_are_the_keyboards_and_the_help_lists_them() {
    let home = xdg_temp();
    let help = String::from_utf8(busfactory(home.path(), &["mcp", "--help"]).stdout).unwrap();
    for cap in ["driver-eval", "config-edit"] {
        assert!(help.contains(cap), "mcp --help does not list {cap}");
        assert!(!busfactory_core::mcp_caps::client_can(cap), "{cap}");
        assert!(busfactory_core::mcp_caps::ALL.contains(&cap), "{cap}");
    }
}

#[test]
fn runs_compare_repro_and_replay_answer_what_the_command_prints() {
    let home = xdg_temp();
    copy_traces(home.path());
    let root = state(home.path()).join("traces");
    let root = root.to_str().unwrap();
    let mut client = McpClient::v2026_07_28(home.path(), &[]);

    let compare = answer(
        &mut client,
        "recorded_runs_compare",
        json!({ "a": "06-basic", "b": "07-deleg" }),
    );
    assert_eq!(
        compare,
        cli_json(
            home.path(),
            &["runs", "compare", "06-basic", "07-deleg", "--root", root]
        )
    );

    let repro = answer(
        &mut client,
        "recorded_runs_repro",
        json!({ "run": "07-deleg" }),
    );
    assert_eq!(
        repro,
        cli_json(home.path(), &["runs", "repro", "07-deleg", "--root", root])
    );

    let replay = answer(
        &mut client,
        "recorded_runs_replay",
        json!({ "run": "06-basic" }),
    );
    let printed = cli(home.path(), &["runs", "replay", "06-basic", "--root", root]);
    assert_eq!(replay["text"], String::from_utf8(printed.stdout).unwrap());

    let events = answer(
        &mut client,
        "recorded_runs_replay",
        json!({ "run": "06-basic", "events": true }),
    );
    let printed = cli(
        home.path(),
        &["runs", "replay", "06-basic", "--events", "--root", root],
    );
    let lines: Vec<Value> = String::from_utf8(printed.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events["events"], json!(lines));
    client.finish();
}

#[test]
fn runs_rerun_says_what_the_command_says_and_starts_nothing() {
    let home = xdg_temp();
    copy_traces(home.path());
    let root = state(home.path()).join("traces");
    let before = tree(&state(home.path()));
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    let said = refusal(
        &mut client,
        "recorded_runs_rerun",
        json!({ "run": "06-basic" }),
    );
    let printed = cli(
        home.path(),
        &[
            "runs",
            "rerun",
            "06-basic",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    let want = stderr(&printed);
    assert!(said.contains("runs rerun is not available yet"), "{said}");
    assert!(want.contains("runs rerun is not available yet"), "{want}");
    assert_eq!(before, tree(&state(home.path())));
    client.finish();
}

#[test]
fn a_run_that_does_not_exist_and_a_root_nobody_may_name_are_refused() {
    let home = xdg_temp();
    copy_traces(home.path());
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    for tool in ["recorded_runs_replay", "recorded_runs_repro"] {
        refusal(&mut client, tool, json!({ "run": "no-such-run" }));
        let e = client
            .call(tool, json!({ "run": "06-basic", "root": "/tmp" }))
            .expect_err("root");
        assert_eq!(e.code, -32602, "{tool}");
    }
    refusal(
        &mut client,
        "recorded_runs_compare",
        json!({ "a": "06-basic", "b": "no-such-run" }),
    );
    let e = client
        .call(
            "recorded_runs_compare",
            json!({ "a": "06-basic", "b": "07-deleg", "result_a": "/etc/passwd" }),
        )
        .expect_err("a path where an object belongs");
    assert_eq!(e.code, -32602);
    client.finish();
}

#[test]
fn session_log_replay_resume_and_export_answer_what_the_command_prints() {
    let home = xdg_temp();
    let id = session(home.path());
    let mut client = McpClient::v2026_07_28(home.path(), &["--allow", "session-transcript"]);

    let log = answer(&mut client, "saved_session_log", json!({ "id": id }));
    let printed = cli(home.path(), &["session", "log", &id]);
    let rows: Vec<Value> = String::from_utf8(printed.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(!rows.is_empty());
    assert_eq!(log["commits"], json!(rows));

    let hash = answer(&mut client, "saved_session_replay", json!({ "id": id }));
    assert_eq!(hash, cli_json(home.path(), &["session", "replay", &id]));

    let resumed = answer(&mut client, "saved_session_resume", json!({ "id": id }));
    assert_eq!(resumed, cli_json(home.path(), &["session", "resume", &id]));
    let said = refusal(
        &mut client,
        "saved_session_resume",
        json!({ "id": id, "run": "R1", "message": "go on" }),
    );
    assert!(said.contains("not yet"), "{said}");

    let dir = state(home.path()).join("sessions").join(&id);
    let jsonl = answer(
        &mut client,
        "saved_session_export",
        json!({ "id": id, "format": "jsonl" }),
    );
    let printed = cli(
        home.path(),
        &["session", "export", &id, "--format", "jsonl"],
    );
    let lines: Vec<Value> = String::from_utf8(printed.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let from_tool: Vec<Value> = jsonl["runs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["lines"].as_array().unwrap().clone())
        .collect();
    assert_eq!(from_tool, lines);

    assert!(!dir.join("export").exists());
    let md = answer(&mut client, "saved_session_export", json!({ "id": id }));
    assert!(!dir.join("export").exists(), "the tool wrote a file");
    let printed = cli(home.path(), &["session", "export", &id]);
    let written = String::from_utf8(printed.stdout).unwrap();
    let file = fs::read_to_string(written.lines().next().unwrap()).unwrap();
    assert_eq!(md["runs"][0]["markdown"], file);

    for tool in [
        "saved_session_log",
        "saved_session_replay",
        "saved_session_resume",
        "saved_session_export",
    ] {
        refusal(&mut client, tool, json!({ "id": "../../etc" }));
        refusal(
            &mut client,
            tool,
            json!({ "id": "01J9ZQ8X3K5M7N2P4R6T8V0W2Y" }),
        );
    }
    client.finish();
}

#[test]
fn driver_and_skill_validate_answer_what_the_command_prints_even_when_it_finds_errors() {
    let home = xdg_temp();
    let project = home.path().join("proj");
    fs::create_dir_all(project.join(".busfactory/drivers")).unwrap();
    fs::create_dir_all(project.join(".busfactory/skills/deploy")).unwrap();
    fs::write(
        project.join(".busfactory/drivers/a.md"),
        "---\nname: a\ndescription: fine\nskills: [missing-skill]\n---\nDo.\n",
    )
    .unwrap();
    fs::write(
        project.join(".busfactory/skills/deploy/SKILL.md"),
        "---\nname: deploy\ndescription: ships\n---\nbody\n",
    )
    .unwrap();
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    let driver = answer(&mut client, "driver_validate", json!({}));
    assert_eq!(driver, cli_json(home.path(), &["driver", "validate"]));
    assert_eq!(driver["ok"], false);
    let skill = answer(&mut client, "skill_validate", json!({}));
    assert_eq!(skill, cli_json(home.path(), &["skill", "validate"]));
    let one = answer(
        &mut client,
        "driver_validate",
        json!({ "path": ".busfactory/drivers/a.md" }),
    );
    assert_eq!(
        one,
        cli_json(
            home.path(),
            &["driver", "validate", ".busfactory/drivers/a.md"]
        )
    );
    let e = client
        .call("driver_validate", json!({ "path": "../../etc/passwd" }))
        .map(|r| r["isError"].clone());
    assert!(e.is_err() || e == Ok(json!(true)), "{e:?}");
    client.finish();
}

#[test]
fn driver_eval_runs_the_cases_and_answers_the_scorecard_the_command_prints() {
    let home = xdg_temp();
    let cases = home.path().join("proj/.busfactory/evals/explore");
    fs::create_dir_all(&cases).unwrap();
    fs::write(
        cases.join("one.toml"),
        "prompt = \"map the repo\"\ndone_when = \"true\"\n",
    )
    .unwrap();
    fs::write(
        cases.join("two.toml"),
        "prompt = \"map it again\"\ndone_when = \"false\"\n",
    )
    .unwrap();
    let mut client = McpClient::v2026_07_28(
        home.path(),
        &["--allow", "driver-eval", "--confirm", "never"],
    );
    let card = answer(&mut client, "driver_eval", json!({ "name": "explore" }));
    let printed = cli_json(home.path(), &["driver", "eval", "explore"]);
    assert_eq!(card["summary"], printed["summary"]);
    assert_eq!(card["driver"], printed["driver"]);
    assert_eq!(card["scorecard_version"], printed["scorecard_version"]);
    assert_eq!(card["cases"][0]["result"], "pass");
    assert_eq!(card["cases"][1]["result"], "fail");
    client.finish();
}

#[test]
fn driver_eval_refuses_what_it_cannot_run_and_starts_nothing() {
    let home = xdg_temp();
    let before = tree(&state(home.path()));
    let mut client = McpClient::v2026_07_28(
        home.path(),
        &["--allow", "driver-eval", "--confirm", "never"],
    );
    refusal(
        &mut client,
        "driver_eval",
        json!({ "name": "no-such-driver" }),
    );
    refusal(&mut client, "driver_eval", json!({ "name": "explore" }));
    let e = client
        .call("driver_eval", json!({ "name": "explore", "cases": "/etc" }))
        .expect_err("the cases directory is not the client's to name");
    assert_eq!(e.code, -32602);
    assert!(!state(home.path()).join("sessions").exists());
    assert_eq!(before, tree(&state(home.path())));
    client.finish();
}

#[test]
fn config_edit_sets_one_value_keeps_the_rest_of_the_file_and_checks_the_result() {
    let home = xdg_temp();
    let file = config_file(home.path());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        "# mine\n[ui]\ntheme = \"recording\" # the look\n\n[persist]\nlog_files_kept = 7\n",
    )
    .unwrap();
    let mut client = McpClient::v2026_07_28(
        home.path(),
        &["--allow", "config-edit", "--confirm", "never"],
    );
    let done = answer(
        &mut client,
        "config_edit",
        json!({ "key": "persist.log_files_kept", "value": 3 }),
    );
    assert_eq!(done["key"], "persist.log_files_kept");
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("# mine") && text.contains("# the look"),
        "{text}"
    );
    assert!(text.contains("log_files_kept = 3"), "{text}");
    let shown = cli_json(home.path(), &["config", "show"]);
    assert_eq!(shown["persist"]["log_files_kept"], 3);
    assert!(cli(home.path(), &["config", "validate"]).status.success());
    client.finish();
}

#[test]
fn config_edit_can_never_widen_permissions_mcp_allow_or_credentials() {
    let home = xdg_temp();
    let file = config_file(home.path());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "[ui]\ntheme = \"recording\"\n").unwrap();
    let before = fs::read(&file).unwrap();
    let mut client = McpClient::v2026_07_28(
        home.path(),
        &["--allow", "config-edit", "--confirm", "never"],
    );
    let attempts = [
        ("defaults.permission_mode", json!("bypass")),
        ("control.mcp_allow", json!(["run", "depot-control"])),
        ("control.attach", json!(true)),
        ("tools.allow", json!(["bash(*)"])),
        ("tools.deny_patterns", json!([])),
        ("hooks", json!({})),
        ("account", json!([{ "name": "x", "provider": "fake" }])),
        ("provider", json!([{ "id": "x" }])),
        ("mcp.evil", json!({ "command": "sh" })),
        ("limits.max_cost_usd", json!(1000)),
        ("drivers.trusted_dirs", json!(["/"])),
        ("skills.extra_dirs", json!(["/"])),
        ("continuity.dir", json!("../../..")),
        ("ui", json!({ "theme": "x" })),
        ("ui.theme.deeper", json!(1)),
        ("persist.session_retention_days", json!("not a number")),
        ("", json!(1)),
        ("ui..theme", json!(1)),
        ("persist.nope", json!(1)),
    ];
    for (key, value) in attempts {
        refusal(
            &mut client,
            "config_edit",
            json!({ "key": key, "value": value }),
        );
        assert_eq!(before, fs::read(&file).unwrap(), "{key} changed the file");
    }
    let e = client
        .call(
            "config_edit",
            json!({ "key": "ui.theme", "value": "x", "path": "/etc/hosts" }),
        )
        .expect_err("the file is not the client's to name");
    assert_eq!(e.code, -32602);
    client.finish();
}

#[cfg(unix)]
#[test]
fn driver_validate_refuses_a_link_that_leaves_the_project_818() {
    let home = xdg_temp();
    let project = home.path().join("proj");
    fs::create_dir_all(project.join(".busfactory/drivers")).unwrap();
    let outside = home.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("secret.md"),
        "---\nname: leaked-name-818\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.join("secret.md"),
        project.join(".busfactory/drivers/link.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, project.join(".busfactory/drivers/dir")).unwrap();
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    for path in [
        ".busfactory/drivers/link.md",
        ".busfactory/drivers/dir/secret.md",
    ] {
        let reply = client.call("driver_validate", json!({ "path": path }));
        let said = match &reply {
            Ok(v) => v.to_string(),
            Err(e) => e.message.clone(),
        };
        assert!(
            reply.as_ref().map_or(true, |v| v["isError"] == true),
            "{path}: {said}"
        );
        assert!(!said.contains("leaked-name-818"), "{path}: {said}");
    }
    client.finish();
}

#[test]
fn driver_validate_without_a_path_skips_links_that_leave_the_project_and_says_so_818b() {
    let home = xdg_temp();
    let project = home.path().join("proj");
    fs::create_dir_all(project.join(".busfactory/drivers")).unwrap();
    let outside = home.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("secret.md"),
        "---\nname: leaked-name-818\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.join("secret.md"),
        project.join(".busfactory/drivers/l.md"),
    )
    .unwrap();
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    let reply = client
        .call("driver_validate", json!({}))
        .unwrap()
        .to_string();
    assert!(!reply.contains("leaked-name-818"), "{reply}");
    assert!(
        reply.contains("skipped"),
        "the skipped link is not mentioned: {reply}"
    );
    client.finish();
}

#[test]
fn a_drivers_or_skills_folder_that_is_itself_a_link_out_of_the_project_is_skipped_818c() {
    let home = xdg_temp();
    let project = home.path().join("proj");
    fs::create_dir_all(project.join(".busfactory")).unwrap();
    let outside = home.path().join("outside");
    fs::create_dir_all(outside.join("drivers")).unwrap();
    fs::create_dir_all(outside.join("skills/x")).unwrap();
    fs::write(
        outside.join("drivers/d.md"),
        "---\nname: leaked-driver-818c\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    fs::write(
        outside.join("skills/x/SKILL.md"),
        "---\nname: leaked-skill-818c\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("drivers"), project.join(".busfactory/drivers"))
        .unwrap();
    std::os::unix::fs::symlink(outside.join("skills"), project.join(".busfactory/skills")).unwrap();
    let mut client = McpClient::v2026_07_28(home.path(), &[]);
    for tool in ["driver_validate", "skill_validate"] {
        let reply = client.call(tool, json!({})).unwrap().to_string();
        assert!(!reply.contains("leaked-"), "{tool}: {reply}");
    }
    let reply = client
        .call("driver_validate", json!({}))
        .unwrap()
        .to_string();
    assert!(reply.contains("skipped"), "{reply}");
    client.finish();
}
