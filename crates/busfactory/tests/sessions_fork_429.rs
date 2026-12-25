//! #429: `busfactory sessions fork` starts a run busfactory owns from a copy of an open session.
//! A stand-in `claude` on PATH answers `agents --json`, `--version` and `--help`, records how it
//! was called, and replays a captured stream. No real CLI runs here.

#![cfg(unix)]

mod common;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use common::*;
use rustix::fs::{open, Mode, OFlags};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};

const S: &str = "22222222-2222-4222-8222-222222222222";

fn spike(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code/spike-281")
        .join(name)
}

/// `busfactory sessions fork <S> <prompt>` against a stand-in whose `--help` is `help`.
fn fork(home: &Path, help: &str) -> Command {
    let work = home.join("work");
    let bin = home.join("bin");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::write(home.join("help.txt"), help).unwrap();
    fs::write(
        home.join("drivers.json"),
        format!(
            r#"[{{"sessionId":"{S}","name":"api","cwd":"{}","kind":"interactive","status":"idle"}}]"#,
            work.display()
        ),
    )
    .unwrap();
    let h = home.display();
    let script = format!(
        r#"#!/bin/sh
case "$1" in
  agents) cat '{h}/agents.json' ;;
  --version) cat '{version}' ;;
  --help) cat '{h}/help.txt' ;;
  *) echo "$@" > '{h}/argv'; pwd > '{h}/cwd'; cat > '{h}/stdin'; cat '{stream}' ;;
esac
"#,
        version = spike("01-version.txt").display(),
        stream = spike("06-basic.stdout.jsonl").display(),
    );
    let p = bin.join("claude");
    fs::write(&p, script).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    let mut c = command(home);
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("CLAUDE_CONFIG_DIR", home.join("cfg"))
        .env("BUSFACTORY_CONFIG", home.join("none.toml"))
        .args(["sessions", "fork", S, "try the other design"]);
    c
}

fn help() -> String {
    fs::read_to_string(spike("02-help.txt")).unwrap()
}

/// Runs `c` with a pseudo terminal on stdin and stdout, answering the prompt with `answer`.
fn at_a_terminal(mut c: Command, answer: &str) -> (ExitStatus, String, String) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )
    .unwrap();
    let mut master = fs::File::from(master);
    let child = c
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // `c` holds the slave too: without this the read below never sees the end.
    drop(c);
    master.write_all(answer.as_bytes()).unwrap();
    let mut reader = master.try_clone().unwrap();
    let screen = std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            all.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&all).into_owned()
    });
    let o = child.wait_with_output().unwrap();
    (o.status, screen.join().unwrap(), stderr(&o))
}

#[test]
fn fork_without_a_terminal_starts_nothing() {
    let home = busfactory_testkit::xdg_temp();
    let o = fork(home.path(), &help()).output().unwrap();
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no tty means no fork"),
        "{}",
        stderr(&o)
    );
    assert!(!home.path().join("argv").exists());
    assert!(!home.path().join("state/busfactory/traces").exists());
}

#[test]
fn a_confirmed_fork_is_a_new_session_in_a_run_busfactory_owns() {
    let home = busfactory_testkit::xdg_temp();
    let (status, screen, err) = at_a_terminal(fork(home.path(), &help()), "y\n");
    assert!(status.success(), "{screen}\n{err}");
    let argv = fs::read_to_string(home.path().join("argv")).unwrap();
    assert!(
        argv.contains(&format!("--resume {S} --fork-session")),
        "{argv}"
    );
    assert!(argv.contains("--permission-prompts none"), "{argv}");
    assert!(
        !argv.contains("try the other design"),
        "the prompt goes on stdin: {argv}"
    );
    let stdin = fs::read_to_string(home.path().join("stdin")).unwrap();
    assert_eq!(stdin, "try the other design");
    let cwd = fs::read_to_string(home.path().join("cwd")).unwrap();
    assert!(cwd.trim_end().ends_with("/work"), "{cwd}");

    let runs: Vec<_> = fs::read_dir(home.path().join("state/busfactory/traces"))
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(screen.contains(&runs[0]), "{screen}");
    let events = fs::read_to_string(
        home.path()
            .join("state/busfactory/traces")
            .join(&runs[0])
            .join("events.jsonl"),
    )
    .unwrap();
    assert!(events.contains("attempt_completed"), "{events}");
    assert!(!events.contains("try the other design"), "metadata only");
    let audit = fs::read_to_string(
        home.path()
            .join("state/busfactory/taps/control/audit.jsonl"),
    )
    .unwrap();
    assert!(audit.contains(r#""action":"fork""#), "{audit}");
    assert!(
        audit.contains(S) && !audit.contains("try the other"),
        "{audit}"
    );
}

#[test]
fn saying_no_starts_nothing() {
    let home = busfactory_testkit::xdg_temp();
    let (status, screen, err) = at_a_terminal(fork(home.path(), &help()), "n\n");
    assert!(!status.success(), "{screen}");
    assert!(err.contains("not confirmed"), "{err}");
    assert!(!home.path().join("argv").exists());
    assert!(!home.path().join("state/busfactory/traces").exists());
}

#[test]
fn a_cli_without_fork_session_is_never_asked_to_resume() {
    let home = busfactory_testkit::xdg_temp();
    let help = help().replace("--fork-session", "--something-else ");
    let (status, _, err) = at_a_terminal(fork(home.path(), &help), "y\n");
    assert!(!status.success());
    assert!(err.contains("--fork-session"), "{err}");
    assert!(!home.path().join("argv").exists());
}
