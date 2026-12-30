#![cfg(feature = "client-only")]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use busfactory_rigyard_cli::cli::Cli;
use busfactory_rigyard_cli::exit::{NOT_FOUND, REFUSED, USAGE};
use clap::CommandFactory;
use serde_json::{json, Value};
use tempfile::TempDir;

const NO_JOB: &str = "01900000-0000-7000-8000-000000000000";

fn start(root: &Path, args: &[&str]) -> Command {
    fs::create_dir_all(root.join("work")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rigyard"));
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("RIGYARD_HOME", root.join("state"))
        .env("RIGYARD_TICK", "1000")
        .env("RIGYARD_CPUS", "4")
        .env("RIGYARD_MEMORY_BYTES", (8u64 << 30).to_string())
        .env("RIGYARD_POLL_MS", "20")
        .env("RIGYARD_LAUNCH", root.join("no-launcher"))
        .current_dir(root.join("work"));
    command
}

fn finish(mut command: Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            child.kill().unwrap();
            break;
        }
        sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn rigyard(root: &Path, args: &[&str]) -> Output {
    finish(start(root, args), "")
}

fn dump(out: &Output) -> String {
    format!(
        "status {:?}\n--- stdout\n{}\n--- stderr\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn assert_plain_refusal(out: &Output) {
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(REFUSED)), "{}", dump(out));
    assert!(said.starts_with("rigyard: "), "{}", dump(out));
    assert!(said.contains("client-only"), "{}", dump(out));
    assert!(said.contains("this machine"), "{}", dump(out));
    assert_eq!(said.trim_end().lines().count(), 1, "{}", dump(out));
}

fn assert_nothing_ran(root: &Path) {
    assert!(!root.join("work/ran").exists());
    let out = rigyard(root, &["--json", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", dump(&out));
    let jobs: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(jobs, json!([]), "{}", dump(&out));
}

#[test]
fn the_version_says_client_only_and_keeps_the_product_name_916() {
    let root = TempDir::new().unwrap();
    let out = rigyard(root.path(), &["--version"]);
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.starts_with("rigyard "), "{said}");
    assert!(said.contains("client-only"), "{said}");
    assert!(said.trim_end().ends_with("(busfactory)"), "{said}");
}

#[test]
fn run_refuses_a_local_job_with_one_plain_line_and_runs_nothing_916() {
    let root = TempDir::new().unwrap();
    let out = rigyard(root.path(), &["run", "--", "sh", "-c", "touch ran; exit 0"]);
    assert_plain_refusal(&out);
    assert_nothing_ran(root.path());
}

#[test]
fn run_refuses_whatever_flags_it_is_given_916() {
    let root = TempDir::new().unwrap();
    for host in [None, Some("local"), Some("mars")] {
        let mut args = vec![
            "run",
            "--project",
            "p",
            "--cpus",
            "2",
            "--memory",
            "4GiB",
            "--priority",
            "low",
            "--queue-timeout",
            "5",
            "--timeout",
            "60",
            "--idempotency-key",
            "k",
            "--client",
            "c",
            "--min-level",
            "reduced",
        ];
        if let Some(host) = host {
            args.extend(["--host", host]);
        }
        args.extend(["--", "sh", "-c", "touch ran"]);
        assert_plain_refusal(&rigyard(root.path(), &args));
    }
    assert_nothing_ran(root.path());
}

#[test]
fn submit_refuses_with_and_without_a_driver_and_queues_nothing_916() {
    let root = TempDir::new().unwrap();
    for extra in [vec![], vec!["--no-driver"]] {
        let mut args = vec!["submit"];
        args.extend(extra);
        args.extend(["--", "sh", "-c", "touch ran"]);
        assert_plain_refusal(&rigyard(root.path(), &args));
    }
    assert_nothing_ran(root.path());
}

#[test]
fn retry_drive_and_hosts_probe_refuse_too_916() {
    let root = TempDir::new().unwrap();
    for args in [
        vec!["retry", NO_JOB],
        vec!["retry", NO_JOB, "--acknowledge-unknown", "--no-driver"],
        vec!["drive", NO_JOB],
        vec!["hosts", "probe"],
    ] {
        assert_plain_refusal(&rigyard(root.path(), &args));
    }
    assert_nothing_ran(root.path());
}

#[test]
fn route_install_refuses_and_leaves_the_shim_directory_alone_916() {
    let root = TempDir::new().unwrap();
    let shims = root.path().join("shims");
    let out = rigyard(
        root.path(),
        &["route", "install", "--shim-dir", shims.to_str().unwrap()],
    );
    assert_plain_refusal(&out);
    assert!(!shims.exists());
}

fn mcp_refusal(root: &Path, tool: &str, arguments: Value) {
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
    ]
    .iter()
    .map(|m| format!("{m}\n"))
    .collect::<String>();
    let out = finish(start(root, &["mcp", "--allow", "submit"]), &input);
    let answer = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|m| m["id"] == 2)
        .unwrap_or_else(|| panic!("{}", dump(&out)));
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("client-only"), "{answer}");
    assert!(text.contains("this machine"), "{answer}");
}

#[test]
fn the_mcp_submit_tool_refuses_in_the_same_words_916() {
    let root = TempDir::new().unwrap();
    mcp_refusal(
        root.path(),
        "rigyard_submit",
        json!({"argv": ["sh", "-c", "touch ran"]}),
    );
    assert_nothing_ran(root.path());
}

#[test]
fn the_mcp_retry_tool_refuses_in_the_same_words_916() {
    let root = TempDir::new().unwrap();
    mcp_refusal(root.path(), "rigyard_retry", json!({"job_id": NO_JOB}));
    assert_nothing_ran(root.path());
}

#[test]
fn a_routed_build_through_a_shim_refuses_and_never_starts_the_real_command_916() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("cargo"), "#!/bin/sh\ntouch ran\n").unwrap();
    fs::set_permissions(bin.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut shim = start(root.path(), &["route", "shim", "cargo", "--", "build"]);
    shim.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    assert_plain_refusal(&finish(shim, ""));
    assert_nothing_ran(root.path());
}

#[test]
fn doctor_does_not_ask_for_a_launcher_that_this_build_never_uses_916() {
    let root = TempDir::new().unwrap();
    let out = rigyard(root.path(), &["--json", "doctor"]);
    assert_eq!(out.status.code(), Some(0), "{}", dump(&out));
    let checks: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    let launcher = checks.iter().find(|c| c["name"] == "launcher").unwrap();
    assert_eq!(launcher["level"], "ok", "{launcher}");
    assert!(
        launcher["detail"].as_str().unwrap().contains("client-only"),
        "{launcher}"
    );
}

#[test]
fn the_read_only_commands_still_answer_916() {
    let root = TempDir::new().unwrap();
    for args in [
        vec!["list"],
        vec!["status"],
        vec!["queue"],
        vec!["hosts"],
        vec!["audit"],
        vec!["report"],
        vec!["logs", NO_JOB],
        vec!["status", NO_JOB],
    ] {
        let out = rigyard(root.path(), &args);
        let code = out.status.code().unwrap();
        assert!(
            code == 0 || code == i32::from(NOT_FOUND),
            "{args:?}: {}",
            dump(&out)
        );
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("client-only"),
            "{args:?}: {}",
            dump(&out)
        );
    }
}

#[test]
fn a_bad_argument_is_a_usage_error_like_in_the_linux_build_916() {
    let root = TempDir::new().unwrap();
    for args in [vec!["run"], vec!["run", "--cpus", "two", "--", "true"]] {
        let out = rigyard(root.path(), &args);
        assert_eq!(out.status.code(), Some(i32::from(USAGE)), "{}", dump(&out));
    }
}

#[test]
fn the_command_line_has_the_same_words_as_the_linux_build_916() {
    let words: Vec<String> = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    assert_eq!(
        words,
        [
            "submit", "run", "drive", "wait", "status", "list", "logs", "cancel", "retry", "queue",
            "hosts", "audit", "report", "doctor", "route", "mcp", "tui"
        ]
    );
}
