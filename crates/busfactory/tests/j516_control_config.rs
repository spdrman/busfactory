//! #516: the control switches and the `/mcp` capabilities can be saved to the user config and are
//! read back at the next start. The real binary runs in a pty, so what is typed here is what the
//! keyboard types, and `busfactory mcp` talks to it over the real control socket.
#![cfg(unix)]

mod common;

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use common::{busfactory, command};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcsetwinsize, Winsize};
use serde_json::{json, Value};

/// A `busfactory` terminal session in a pty.
struct Terminal {
    child: Child,
    keyboard: File,
    painted: Arc<Mutex<Vec<u8>>>,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Terminal {
    /// Starts it and waits for the first paint.
    fn start(home: &Path, run: &Path, flags: &[&str]) -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let size = Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&master, size).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(name.to_str().unwrap())
                .unwrap()
        };
        let child = command(home)
            .args(flags)
            .env("TERM", "xterm-256color")
            .env("XDG_RUNTIME_DIR", run)
            .stdin(Stdio::from(slave()))
            .stdout(Stdio::from(slave()))
            .stderr(Stdio::from(slave()))
            .spawn()
            .unwrap();
        let keyboard = File::from(master);
        let mut screen = keyboard.try_clone().unwrap();
        let painted = Arc::new(Mutex::new(Vec::new()));
        let sink = painted.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = screen.read(&mut buf) {
                sink.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        until("the first paint", || painted.lock().unwrap().len() >= 400);
        std::thread::sleep(Duration::from_secs(1));
        Self {
            child,
            keyboard,
            painted,
        }
    }

    /// The words painted so far. A cursor move (the blank cells it skips) counts as a space.
    fn words(&self) -> String {
        let painted = String::from_utf8_lossy(&self.painted.lock().unwrap()).into_owned();
        let mut parts = painted.split("\x1b[");
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            let end = part.find(|c: char| c.is_ascii_alphabetic());
            if let Some(end) = end {
                if part.as_bytes()[end] != b'm' {
                    out.push(' ');
                }
                out.push_str(&part[end + 1..]);
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn line(&mut self, line: &str) {
        self.keyboard.write_all(line.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        self.keyboard.write_all(b"\r").unwrap();
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "waited 20 s for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn short_run() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap()
}

fn config_file(home: &Path) -> PathBuf {
    home.join(".config/busfactory/config.toml")
}

fn write_config(home: &Path, text: &str) {
    let file = config_file(home);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// The saved file once it holds a `[control]` table.
fn saved(home: &Path) -> (String, toml::Table) {
    let mut found = None;
    until("a [control] table in the config", || {
        let text = std::fs::read_to_string(config_file(home)).unwrap_or_default();
        let table: Option<toml::Table> = toml::from_str(&text).ok();
        found = table
            .and_then(|t| t.get("control")?.as_table().cloned())
            .map(|t| (text, t));
        found.is_some()
    });
    found.unwrap()
}

fn client(home: &Path, run: &Path, allow: &str) -> McpClient {
    let mut cmd = mcp_command(home, &["--confirm", "never"]);
    for cap in allow.split(',') {
        cmd.args(["--allow", cap]);
    }
    cmd.env("XDG_RUNTIME_DIR", run);
    McpClient::spawn(cmd, Protocol::V2026_07_28, home)
}

/// What `session_present` answers once the session's socket is there.
fn present(c: &mut McpClient) -> Value {
    let mut out = Value::Null;
    until("the session to answer session_present", || {
        out = c
            .call(
                "session_present",
                json!({"title": "plan", "message": "one"}),
            )
            .unwrap_or_else(|e| panic!("{e:?}"));
        !out.to_string().contains("no live busfactory session")
    });
    out
}

#[test]
fn j516_a_config_with_present_true_starts_with_panels_on() {
    let home = xdg_temp();
    let run = short_run();
    write_config(home.path(), "[control]\npresent = true\n");
    let _t = Terminal::start(home.path(), run.path(), &[]);
    let out = present(&mut client(home.path(), run.path(), "present"));
    assert!(!out.to_string().contains("panels are off"), "{out}");
    assert_eq!(out["structuredContent"]["status"], "pending", "{out}");
}

#[test]
fn j516_the_session_says_which_switches_came_from_the_file() {
    let home = xdg_temp();
    let run = short_run();
    write_config(
        home.path(),
        "[control]\npresent = true\nattach = true\nmcp_allow = [\"write\"]\n",
    );
    let t = Terminal::start(home.path(), run.path(), &["--control-permission"]);
    // `permission` came from the flag, so the line does not claim it for the file.
    let line = "config.toml [control] switched on: present, attach, mcp write";
    let words = t.words();
    assert!(words.contains(line), "{words}");
    assert!(!words.contains("attach, permission"), "{words}");
}

#[test]
fn j516_a_flag_wins_over_a_config_that_says_off() {
    let home = xdg_temp();
    let run = short_run();
    write_config(home.path(), "[control]\npresent = false\n");
    let _t = Terminal::start(home.path(), run.path(), &["--control-present"]);
    let out = present(&mut client(home.path(), run.path(), "present"));
    assert_eq!(out["structuredContent"]["status"], "pending", "{out}");
}

#[test]
fn j516_attach_control_save_writes_the_table_and_the_next_start_reads_it() {
    let home = xdg_temp();
    let run = short_run();
    write_config(home.path(), "# mine\n[limits]\nmax_turns = 7 # keep\n");
    let mut t = Terminal::start(home.path(), run.path(), &["--control-permission"]);
    t.line("/attach control present on");
    t.line("/attach control save");
    let (text, control) = saved(home.path());
    assert_eq!(control["present"].as_bool(), Some(true), "{text}");
    assert_eq!(control["attach"].as_bool(), Some(false), "{text}");
    assert_eq!(control["permission"].as_bool(), Some(true), "{text}");
    assert!(
        text.contains("# mine\n[limits]\nmax_turns = 7 # keep\n"),
        "{text}"
    );
    drop(t);

    let _t = Terminal::start(home.path(), run.path(), &[]);
    let out = present(&mut client(home.path(), run.path(), "present"));
    assert_eq!(out["structuredContent"]["status"], "pending", "{out}");
}

#[test]
fn j516_mcp_save_keeps_what_the_keyboard_allowed_for_the_next_start() {
    let home = xdg_temp();
    let run = short_run();
    let mut t = Terminal::start(home.path(), run.path(), &[]);
    t.line("/mcp allow write");
    t.line("/mcp allow gates");
    t.line("/mcp save");
    let (text, control) = saved(home.path());
    let caps: Vec<&str> = control["mcp_allow"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(caps, ["gates", "write"], "{text}");
    drop(t);

    let _t = Terminal::start(home.path(), run.path(), &[]);
    // `present` only so this server has a reason to ask the session; `write` comes from the file.
    let mut c = client(home.path(), run.path(), "present");
    until("workflow_create in tools/list", || {
        c.list_tools()
            .iter()
            .any(|t| t["name"] == "workflow_create")
    });
}

#[test]
fn j516_a_client_can_never_save_over_mcp() {
    let home = xdg_temp();
    let run = short_run();
    let before = "[limits]\nmax_turns = 7\n";
    write_config(home.path(), before);
    let mut t = Terminal::start(home.path(), run.path(), &[]);
    t.line("/attach control present on");
    t.line("/mcp allow write");
    let mut c = client(home.path(), run.path(), "session-command,present");
    let names: Vec<String> = c
        .list_tools()
        .iter()
        .map(|t| t["name"].to_string())
        .filter(|n| n.contains("save") && !n.contains("saved_session"))
        .collect();
    assert!(names.is_empty(), "a tool saves: {names:?}");
    for line in [
        "/mcp save",
        "/attach control save",
        "  /attach control save",
        "/mcp\tsave",
    ] {
        let mut out = String::new();
        until("the session to answer session_command", || {
            out = match c.call("session_command", json!({ "line": line })) {
                Ok(v) => {
                    assert_eq!(v["isError"], true, "{line}: {v}");
                    v.to_string()
                }
                Err(e) => e.message,
            };
            !out.contains("no live busfactory session")
        });
    }
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        std::fs::read_to_string(config_file(home.path())).unwrap(),
        before
    );
}

#[test]
fn j516_a_project_file_cannot_switch_control_on() {
    let home = xdg_temp();
    let proj = home.path().join("proj/.busfactory");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join("settings.toml"),
        "[control]\npresent = true\nattach = true\npermission = true\nmcp_allow = [\"run\"]\n",
    )
    .unwrap();
    let out = busfactory(home.path(), &["--json", "config", "show"]);
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        shown["control"],
        json!({"present": false, "attach": false, "permission": false, "mcp_allow": [], "attach_capacity_max": null})
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("[control] is user-only"), "{err}");
}

#[test]
fn j516_a_capability_that_does_not_exist_is_a_config_error() {
    let home = xdg_temp();
    write_config(home.path(), "[control]\nmcp_allow = [\"rnu\"]\n");
    let out = busfactory(home.path(), &["config", "validate"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("control.mcp_allow") && err.contains("rnu"),
        "{err}"
    );
}
