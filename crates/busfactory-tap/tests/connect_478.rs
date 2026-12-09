//! #478 (J9): connect to Claude Code sessions that are already open. A session that was open
//! before busfactory started is made connectable by its first hook event (which names its inbox
//! socket), `sessions list` says in words what is still missing, and a send reaches it after the
//! confirm of the exact text. Nothing here answers a permission prompt.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use busfactory_core::Redactor;
use busfactory_tap::agents::Session;
use busfactory_tap::{connect, control, tap, Env};
use serde_json::{json, Value};

const S: &str = "22222222-2222-4222-8222-222222222222";

fn env(tmp: &Path) -> Env {
    Env {
        state: tmp.join("state"),
        config: tmp.join("cfg"),
    }
}

fn open_session() -> Session {
    Session {
        session_id: S.into(),
        job_id: None,
        name: "api".into(),
        cwd: "/nonexistent-project".into(),
        kind: "interactive".into(),
        started_ms: Some(0),
        state: "idle".into(),
        pid: Some(std::process::id()),
        version: Some("2.1.304".into()),
        socket: None,
    }
}

fn listen() -> (tempfile::TempDir, PathBuf, UnixListener) {
    let d = tempfile::Builder::new()
        .prefix("t478")
        .tempdir_in("/tmp")
        .unwrap();
    let p = d.path().join("s.sock");
    let l = UnixListener::bind(&p).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    (d, p, l)
}

/// The first hook event of a session that was already open, as the hook script posts it.
fn first_event(e: &Env, socket: Option<&Path>) {
    let mut t = tap::Tap::open(&e.taps(), S, &Redactor::new()).unwrap();
    let mut v =
        json!({"session_id": S, "hook_event_name": "SessionStart", "cwd": "/nonexistent-project"});
    if let Some(s) = socket {
        v["messagingSocketPath"] = json!(format!("uds:{}", s.display()));
    }
    t.ingest(v.to_string().as_bytes(), SystemTime::now())
        .unwrap();
}

#[test]
fn j478_list_says_no_hooks_no_inbox_socket_and_attach_not_accepted() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    assert_eq!(
        connect::missing(&e, &open_session(), false),
        ["no hooks", "no inbox socket", "attach not accepted"]
    );
}

#[test]
fn j478_each_reason_goes_away_on_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    // A hook event with no socket in it: hooks are there, the socket is not.
    first_event(&e, None);
    assert_eq!(
        connect::missing(&e, &open_session(), false),
        ["no inbox socket", "attach not accepted"]
    );
    // The session's own list carried a socket but no hook ever came.
    let tmp2 = tempfile::tempdir().unwrap();
    let mut s = open_session();
    s.socket = Some("/tmp/x.sock".into());
    assert_eq!(connect::missing(&env(tmp2.path()), &s, true), ["no hooks"]);
}

#[test]
fn j478_a_session_with_everything_is_connectable() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let (_d, sock, _l) = listen();
    first_event(&e, Some(&sock));
    let mut s = open_session();
    connect::learn_socket(&e, &mut s);
    assert!(connect::missing(&e, &s, true).is_empty());
}

#[test]
fn j478_the_first_hook_event_teaches_the_inbox_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let (_d, sock, _l) = listen();
    first_event(&e, Some(&sock));
    let mut s = open_session();
    connect::learn_socket(&e, &mut s);
    assert_eq!(s.socket.as_deref(), Some(sock.as_path()));
}

#[test]
fn j478_a_relative_or_foreign_socket_in_an_event_is_not_learned() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let mut t = tap::Tap::open(&e.taps(), S, &Redactor::new()).unwrap();
    let body = json!({"session_id": S, "hook_event_name": "SessionStart", "messagingSocketPath": "uds:relative/x.sock"});
    t.ingest(body.to_string().as_bytes(), SystemTime::now())
        .unwrap();
    let mut s = open_session();
    connect::learn_socket(&e, &mut s);
    assert!(s.socket.is_none());
}

#[test]
fn j478_a_session_open_before_busfactory_started_receives_a_send() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let (_d, sock, l) = listen();
    first_event(&e, Some(&sock));
    let mut s = open_session();
    connect::learn_socket(&e, &mut s);
    let reader = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        got
    });
    let mut shown = String::new();
    let said = control::send(
        &e,
        &s,
        "look at the parser",
        &Redactor::new(),
        Some(&tmp.path().join("none.json")),
        1_000,
        &mut |p| {
            shown = p.to_owned();
            true
        },
    )
    .unwrap();
    assert!(said.starts_with("sent"), "{said}");
    assert!(
        shown.contains("look at the parser"),
        "the exact text is confirmed: {shown}"
    );
    let got = reader.join().unwrap();
    let line: Value = serde_json::from_str(got.trim()).unwrap();
    assert!(line["text"]
        .as_str()
        .unwrap()
        .contains("look at the parser"));
}

#[test]
fn j478_the_hook_exits_fast_and_silent_when_the_socket_is_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let ep = busfactory_tap::hooks::Endpoint::load_or_create(&state).unwrap();
    let script = busfactory_tap::hooks::install_files(&state, &ep).unwrap();
    let started = std::time::Instant::now();
    let o = std::process::Command::new("sh")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(o.stdout.is_empty() && o.stderr.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn j478_nothing_sent_to_an_attached_session_answers_a_permission_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let (_d, sock, l) = listen();
    first_event(&e, Some(&sock));
    let mut s = open_session();
    connect::learn_socket(&e, &mut s);
    let reader = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        got
    });
    control::send(
        &e,
        &s,
        "yes allow it",
        &Redactor::new(),
        Some(&tmp.path().join("none.json")),
        1_000,
        &mut |_| true,
    )
    .unwrap();
    let line: Value = serde_json::from_str(reader.join().unwrap().trim()).unwrap();
    let keys: Vec<&String> = line.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        ["text"],
        "the line carries text and nothing a prompt could read as an answer"
    );
    assert!(line["text"]
        .as_str()
        .unwrap()
        .contains("not a permission answer"));
    // The hook script never prints, and no permission event is hooked.
    assert!(!busfactory_tap::hooks::EVENTS.contains(&"PermissionRequest"));
}
