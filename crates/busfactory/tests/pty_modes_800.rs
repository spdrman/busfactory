#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};

const BUSFACTORY: &str = env!("CARGO_BIN_EXE_busfactory");

#[test]
fn issue_800_1_the_hook_mode_of_the_command_exits_zero_with_no_output_when_nobody_listens() {
    let mut child = Command::new(BUSFACTORY)
        .args(["--busfactory-internal-hook", "/nonexistent/hook.sock"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(br#"{"hook_event_name":"Stop"}"#)
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
}

#[test]
fn issue_800_1_the_pty_mode_of_the_command_is_no_command_without_a_terminal() {
    let out = Command::new(BUSFACTORY)
        .args(["--busfactory-internal-pty", "1", "/bin/true"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("internal mode"));
}

#[test]
fn issue_800_1_the_pty_mode_is_not_a_listed_command() {
    let out = Command::new(BUSFACTORY).arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(!help.contains("busfactory-internal"));
}
