mod common;

use std::collections::BTreeSet;
use std::fs;

use common::session::*;
use common::*;
use serde_json::{json, Value};

const READ_ONLY: [&str; 9] = [
    "rigyard_audit",
    "rigyard_doctor",
    "rigyard_hosts",
    "rigyard_list",
    "rigyard_logs",
    "rigyard_queue",
    "rigyard_report",
    "rigyard_status",
    "rigyard_wait",
];

fn initialize(session: &mut Session, version: &str, client: &str) -> Value {
    let answer = session.request(
        "initialize",
        json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": client, "version": "1"}}),
    );
    session.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    answer
}

fn map_rows() -> Vec<Vec<String>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/rigyard/ry-13/depot-map.csv"
    );
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| l.split(',').map(str::to_owned).collect())
        .collect()
}

fn depot_actions() -> Vec<String> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../busfactory-depot/src/cli.rs"
    );
    let text = fs::read_to_string(path).unwrap();
    let start = text.find("pub enum Action {").unwrap();
    let body = &text[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    body.lines()
        .skip(1)
        .filter(|l| l.starts_with("    ") && !l.starts_with("     "))
        .filter(|l| l.trim_start().starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|l| {
            let name: String = l
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let mut kebab = String::new();
            for (i, c) in name.chars().enumerate() {
                if c.is_ascii_uppercase() && i > 0 {
                    kebab.push('-');
                }
                kebab.push(c.to_ascii_lowercase());
            }
            kebab
        })
        .collect()
}

#[test]
fn by_default_only_inspection_tools_are_listed_and_the_rest_refuse_with_the_flag_to_use_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &[]);
    initialize(&mut session, "2025-06-18", "probe");
    assert_eq!(session.tool_names(), READ_ONLY);
    let list = session.request("tools/list", json!({}));
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
    for (tool, flag) in [
        ("rigyard_submit", "--allow submit"),
        ("rigyard_retry", "--allow submit"),
        ("rigyard_cancel", "--allow control"),
        ("rigyard_tune", "--allow admin"),
    ] {
        let answer = session.call(
            tool,
            json!({"job_id": "x", "argv": ["true"], "alias": "local"}),
        );
        assert_eq!(answer["result"]["isError"], true, "{tool}: {answer}");
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(flag), "{tool}: {text}");
    }
    session.close();
    assert_eq!(rig.json(&["list"]), json!([]));
}

#[test]
fn each_allow_word_adds_exactly_its_tools_865() {
    let rig = Rig::new();
    let expect = |extra: &[&str]| {
        let mut names: Vec<String> = READ_ONLY.iter().map(|s| s.to_string()).collect();
        names.extend(extra.iter().map(|s| s.to_string()));
        names.sort();
        names
    };
    for (allow, extra) in [
        ("submit", vec!["rigyard_submit", "rigyard_retry"]),
        ("control", vec!["rigyard_cancel"]),
        ("admin", vec!["rigyard_tune"]),
        (
            "submit,control,admin",
            vec![
                "rigyard_submit",
                "rigyard_retry",
                "rigyard_cancel",
                "rigyard_tune",
            ],
        ),
    ] {
        let mut session = Session::start(&rig, &["--allow", allow]);
        initialize(&mut session, "2025-06-18", "probe");
        assert_eq!(session.tool_names(), expect(&extra), "--allow {allow}");
        session.close();
    }
    let bad = rig.run(&["mcp", "--allow", "everything"]);
    assert_eq!(code_of(&bad), 220, "{}", dump(&bad));
}

#[test]
fn a_scripted_claude_code_style_session_submits_inspects_and_cancels_865() {
    let rig = Rig::new();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/protocol/claude-code.jsonl"
    );
    let session = replay(&rig, path);
    let tools: Vec<&str> = session.saved["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(tools.len(), 12);
    assert!(tools.contains(&"rigyard_cancel") && !tools.contains(&"rigyard_tune"));
    println!("TRANSCRIPT claude-code\n{}", session.transcript.join("\n"));
    session.close();
    let job = rig.json(&["list"]);
    assert_eq!(job.as_array().unwrap().len(), 1);
    assert_eq!(job[0]["state"], "cancelled");
    assert_eq!(job[0]["client"], "claude-code");
}

#[test]
fn a_scripted_codex_style_session_waits_retries_abandons_a_wait_and_cancels_865() {
    let rig = Rig::new();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/protocol/codex.jsonl");
    let session = replay(&rig, path);
    assert_eq!(session.saved["failed"].as_array().unwrap().len(), 2);
    assert_eq!(session.saved["all"].as_array().unwrap().len(), 3);
    println!("TRANSCRIPT codex\n{}", session.transcript.join("\n"));
    session.close();
    let jobs = rig.json(&["list"]);
    let states: BTreeSet<&str> = jobs
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, BTreeSet::from(["command_failed", "cancelled"]));
    assert!(jobs
        .as_array()
        .unwrap()
        .iter()
        .all(|j| j["client"] == "codex-mcp-client"));
}

#[test]
fn the_same_work_through_the_cli_and_the_mcp_server_lands_in_one_journal_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &["--allow", "submit,control"]);
    initialize(&mut session, "2025-06-18", "probe");
    let answer = session.call("rigyard_submit", json!({"argv": ["sh", "-c", "exit 5"]}));
    let id = answer["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(rig.until(&id, "command_failed")["exit_code"], 5);
    let cli = rig.submit(&[], &["true"]);
    rig.until(&cli, "succeeded");
    let listed = session.call("rigyard_list", json!({}));
    let ids: Vec<&str> = listed["result"]["structuredContent"]["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["job_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![cli.as_str(), id.as_str()]);
    session.close();
}

#[test]
fn a_bad_message_gets_the_json_rpc_error_for_it_and_the_server_goes_on_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &["--allow", "submit,control"]);
    initialize(&mut session, "2025-06-18", "probe");
    session.send_raw("{nope");
    let parse = session.recv();
    assert_eq!(parse["error"]["code"], -32700, "{parse}");
    assert_eq!(parse["id"], Value::Null);
    let unknown = session.request("resources/list", json!({}));
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");
    let tool = session.call("rigyard_nothing", json!({}));
    assert_eq!(tool["error"]["code"], -32602, "{tool}");
    let missing = session.call("rigyard_status", json!({}));
    assert_eq!(missing["error"]["code"], -32602, "{missing}");
    let wrong = session.call("rigyard_submit", json!({"argv": "ls"}));
    assert_eq!(wrong["error"]["code"], -32602, "{wrong}");
    let absent = session.call("rigyard_status", json!({"job_id": "ffffffff-ffff"}));
    assert_eq!(absent["result"]["isError"], true, "{absent}");
    let ok = session.request("ping", json!({}));
    assert_eq!(ok["result"], json!({}));
    session.close();
}

#[test]
fn an_unsupported_protocol_version_is_answered_with_the_newest_one_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &[]);
    let answer = initialize(&mut session, "2099-01-01", "probe");
    assert_eq!(answer["result"]["protocolVersion"], "2025-06-18");
    session.close();
}

#[test]
fn logs_come_in_bounded_pages_by_byte_offset_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &["--allow", "submit"]);
    initialize(&mut session, "2025-06-18", "probe");
    let answer = session.call(
        "rigyard_submit",
        json!({"argv": ["sh", "-c", "printf 0123456789abcdefghij"]}),
    );
    let id = answer["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    rig.until(&id, "succeeded");
    let first = session.call(
        "rigyard_logs",
        json!({"job_id": id, "offset": 0, "limit": 10}),
    );
    let first = &first["result"]["structuredContent"];
    assert_eq!(first["text"], "0123456789");
    assert_eq!(first["next_offset"], 10);
    assert_eq!(first["more"], true);
    assert_eq!(first["size"], 20);
    let second = session.call(
        "rigyard_logs",
        json!({"job_id": id, "offset": 10, "limit": 10}),
    );
    let second = &second["result"]["structuredContent"];
    assert_eq!(second["text"], "abcdefghij");
    assert_eq!(second["more"], false);
    session.close();
}

#[test]
fn a_wait_with_no_time_left_answers_at_once_and_says_the_job_is_still_going_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &["--allow", "submit,control"]);
    initialize(&mut session, "2025-06-18", "probe");
    let answer = session.call("rigyard_submit", json!({"argv": ["sleep", "30"]}));
    let id = answer["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    rig.until(&id, "running");
    let waited = session.call("rigyard_wait", json!({"job_id": id, "timeout_ms": 0}));
    assert_eq!(
        waited["result"]["structuredContent"]["terminal"], false,
        "{waited}"
    );
    assert_eq!(
        waited["result"]["structuredContent"]["job"]["state"],
        "running"
    );
    session.call("rigyard_cancel", json!({"job_id": id}));
    rig.until(&id, "cancelled");
    session.close();
}

#[test]
fn tune_changes_the_slot_limit_through_the_ledger_and_only_with_admin_865() {
    let rig = Rig::new();
    rig.ok(&["hosts", "probe"]);
    let mut session = Session::start(&rig, &["--allow", "admin"]);
    initialize(&mut session, "2025-06-18", "probe");
    let answer = session.call("rigyard_tune", json!({"alias": "local", "slots": 1}));
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(rig.json(&["hosts"])[0]["slots_limit"], 1);
    let hosts = session.call("rigyard_hosts", json!({}));
    assert_eq!(
        hosts["result"]["structuredContent"]["hosts"][0]["slots_limit"],
        1
    );
    let events = session.call("rigyard_audit", json!({}));
    assert!(events["result"]["structuredContent"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "LIMIT"));
    session.close();
}

#[test]
fn the_depot_map_has_a_row_for_every_old_action_and_a_reason_for_every_gap_865() {
    let rows = map_rows();
    let cli_old: BTreeSet<String> = rows
        .iter()
        .filter(|r| r[0] == "cli" && r[1] != "-")
        .map(|r| r[1].clone())
        .collect();
    let actions: BTreeSet<String> = depot_actions().into_iter().collect();
    assert_eq!(actions.len(), 30, "{actions:?}");
    assert_eq!(cli_old, actions);
    assert_eq!(
        rows.iter().filter(|r| r[0] == "mcp" && r[1] != "-").count(),
        37
    );
    for row in &rows {
        assert_eq!(row.len(), 5, "{row:?}");
        assert!(
            ["carried", "dropped", "deferred", "new"].contains(&row[3].as_str()),
            "{row:?}"
        );
        assert_eq!(
            row[3] == "carried" || row[3] == "new",
            row[2] != "-",
            "{row:?}"
        );
        let least = if row[3] == "dropped" || row[3] == "deferred" {
            20
        } else {
            8
        };
        assert!(row[4].len() >= least, "{row:?}");
    }
}

#[test]
fn every_carried_tool_is_listed_and_every_listed_tool_is_in_the_map_865() {
    let rig = Rig::new();
    let mut session = Session::start(&rig, &["--allow", "submit,control,admin"]);
    initialize(&mut session, "2025-06-18", "probe");
    let listed: BTreeSet<String> = session.tool_names().into_iter().collect();
    session.close();
    let mapped: BTreeSet<String> = map_rows()
        .iter()
        .filter(|r| r[0] == "mcp" && r[2] != "-")
        .map(|r| r[2].clone())
        .collect();
    assert_eq!(listed, mapped);
    assert_eq!(listed.len(), 13);
}

#[test]
fn every_carried_command_answers_help_865() {
    let rig = Rig::new();
    for row in map_rows().iter().filter(|r| r[0] == "cli" && r[2] != "-") {
        let mut args: Vec<&str> = row[2].split(' ').collect();
        args.push("--help");
        let out = rig.run(&args);
        assert_eq!(code_of(&out), 0, "{}: {}", row[2], dump(&out));
    }
}
