//! #800.3 from the command line: a route with live stops starts only for a person who approved
//! exactly this version of it, at a keyboard.
#![cfg(unix)]

mod common;

use std::fs;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, stderr};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};

const ROUTE: &str = r#"
name = "fix"

[live]
permission_mode = "default"
mcp = ["depot_read"]

[[stop]]
driver = "general"
runtime = "cli.claude"
live = true
prompt = "Fix {{input}} and run the tests."
gate = "./ci.sh"
"#;

fn route(home: &Path, text: &str) {
    let dir = home.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("fix.toml"), text).unwrap();
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn files(home: &Path, name: &str) -> Vec<PathBuf> {
    walk(home)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n == name))
        .collect()
}

fn journeys(home: &Path) -> usize {
    files(home, "plan.json")
        .iter()
        .filter(|p| p.to_string_lossy().contains("route-runs"))
        .count()
}

fn in_a_terminal(home: &Path, args: &[&str], typed: &str) -> (String, bool) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = || {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap()
    };
    let mut child = command(home)
        .args(args)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave()))
        .stdout(Stdio::from(slave()))
        .stderr(Stdio::from(slave()))
        .spawn()
        .unwrap();
    let mut writer = File::from(master.try_clone().unwrap());
    let (tx, rx) = mpsc::channel();
    let mut reader = File::from(master);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut out = Vec::new();
    let until = Instant::now() + Duration::from_secs(20);
    let mut sent = false;
    let mut ok = false;
    while Instant::now() < until {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
            out.extend(chunk);
        }
        if !sent && String::from_utf8_lossy(&out).contains("yes") {
            writer.write_all(typed.as_bytes()).unwrap();
            sent = true;
        }
        if let Some(status) = child.try_wait().unwrap() {
            ok = status.success();
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    while let Ok(chunk) = rx.try_recv() {
        out.extend(chunk);
    }
    (String::from_utf8_lossy(&out).into_owned(), ok)
}

#[test]
fn issue_800_3_run_without_a_terminal_does_not_start_and_names_the_command() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let out = busfactory(home.path(), &["route", "run", "fix", "the bug"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("busfactory route approve fix"),
        "{}",
        stderr(&out)
    );
    assert_eq!(journeys(home.path()), 0);
}

#[test]
fn issue_800_3_headless_does_not_skip_the_approval() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let out = busfactory(
        home.path(),
        &["route", "run", "--headless", "fix", "the bug"],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("busfactory route approve fix"),
        "{}",
        stderr(&out)
    );
    assert_eq!(journeys(home.path()), 0);
}

#[test]
fn issue_800_3_headless_is_a_flag_of_run_and_resume_and_nothing_else_offers_it() {
    let home = xdg_temp();
    for args in [["route", "run", "--help"], ["route", "resume", "--help"]] {
        let out = busfactory(home.path(), &args);
        assert!(String::from_utf8_lossy(&out.stdout).contains("--headless"));
    }
    for args in [["route", "approve", "--help"], ["route", "ps", "--help"]] {
        let out = busfactory(home.path(), &args);
        assert!(!String::from_utf8_lossy(&out.stdout).contains("--headless"));
    }
}

#[test]
fn issue_800_3_approve_without_a_terminal_is_refused_and_writes_nothing() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let out = busfactory(home.path(), &["route", "approve", "fix"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("keyboard"), "{}", stderr(&out));
    assert!(files(home.path(), "approvals.json").is_empty());
}

#[test]
fn issue_800_3_a_yes_at_a_keyboard_approves_exactly_this_version() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let (shown, ok) = in_a_terminal(home.path(), &["route", "approve", "fix"], "yes\r");
    assert!(ok, "{shown}");
    for needle in [
        "Fix {{input}} and run the tests.",
        "./ci.sh",
        "default",
        "depot_read",
    ] {
        assert!(shown.contains(needle), "{needle} not in {shown}");
    }
    let file = files(home.path(), "approvals.json");
    assert_eq!(file.len(), 1, "{file:?}");
    assert_eq!(
        fs::metadata(&file[0]).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!file[0].starts_with(home.path().join("proj")));

    let out = busfactory(home.path(), &["route", "run", "fix", "the bug"]);
    assert!(
        !stderr(&out).contains("busfactory route approve"),
        "{}",
        stderr(&out)
    );

    route(
        home.path(),
        &ROUTE.replace("run the tests", "run the tests and push"),
    );
    let out = busfactory(home.path(), &["route", "run", "fix", "the bug"]);
    assert!(
        stderr(&out).contains("busfactory route approve fix"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn issue_800_3_anything_but_a_yes_approves_nothing() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    for typed in ["no\r", "y\r", "\r", "YES please\r"] {
        let (_, ok) = in_a_terminal(home.path(), &["route", "approve", "fix"], typed);
        assert!(!ok, "{typed:?}");
        assert!(files(home.path(), "approvals.json").is_empty(), "{typed:?}");
    }
}

#[test]
fn issue_800_3_run_at_a_terminal_asks_once_and_then_starts() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let (shown, _) = in_a_terminal(home.path(), &["route", "run", "fix", "the bug"], "yes\r");
    assert!(shown.contains("./ci.sh"), "{shown}");
    assert_eq!(files(home.path(), "approvals.json").len(), 1);
}

#[test]
fn issue_800_3_listing_the_routes_of_a_project_runs_none_and_asks_nothing() {
    let home = xdg_temp();
    route(home.path(), ROUTE);
    let out = busfactory(home.path(), &["route", "list"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("fix"));
    assert_eq!(journeys(home.path()), 0);
    assert!(files(home.path(), "approvals.json").is_empty());
}

#[test]
fn issue_800_3_ps_and_stop_with_nothing_going() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["route", "ps"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("no journey"));
    let id = "0190a5c0-0000-7000-8000-000000000000";
    let out = busfactory(home.path(), &["route", "stop", id]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not going"), "{}", stderr(&out));
}

#[test]
fn issue_800_3_the_journey_link_server_stands_alone() {
    let home = xdg_temp();
    let missing = home.path().join("none.link");
    let out = busfactory(
        home.path(),
        &["mcp", "--journey-link", missing.to_str().unwrap()],
    );
    assert!(!out.status.success());
    for extra in [
        ["--allow", "run"],
        ["--allow", "write"],
        ["--http", "127.0.0.1:0"],
    ] {
        let out = busfactory(
            home.path(),
            &[
                "mcp",
                "--journey-link",
                missing.to_str().unwrap(),
                extra[0],
                extra[1],
            ],
        );
        assert_eq!(out.status.code(), Some(2), "{extra:?}: {}", stderr(&out));
    }
}
