//! #429 (phase 2 leftovers of #348): the hardening around `sessions send`. A managed settings file
//! that is there but cannot be read refuses, the socket and its directory are checked again right
//! before the connect, and the 10 a minute limit holds across sessions.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use busfactory_core::Redactor;
use busfactory_tap::agents::Session;
use busfactory_tap::control::{self, Inbound};
use busfactory_tap::Env;

const S: &str = "22222222-2222-4222-8222-222222222222";
const T: &str = "33333333-3333-4333-8333-333333333333";

fn env(tmp: &Path) -> Env {
    Env {
        state: tmp.join("state"),
        config: tmp.join("cfg"),
    }
}

fn session(id: &str, sock: PathBuf) -> Session {
    Session {
        session_id: id.into(),
        job_id: None,
        name: "api".into(),
        cwd: "/nonexistent-project".into(),
        kind: "interactive".into(),
        started_ms: Some(0),
        state: "idle".into(),
        pid: Some(std::process::id()),
        version: None,
        socket: Some(sock),
    }
}

/// A socket in a short path of its own (unix socket paths are about 100 bytes at most).
fn listen() -> (tempfile::TempDir, PathBuf, UnixListener) {
    let d = tempfile::Builder::new()
        .prefix("t429")
        .tempdir_in("/tmp")
        .unwrap();
    let p = d.path().join("s.sock");
    let l = UnixListener::bind(&p).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    l.set_nonblocking(true).unwrap();
    (d, p, l)
}

fn send(
    e: &Env,
    s: &Session,
    managed: Option<&Path>,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, String> {
    control::send(e, s, "hello", &Redactor::new(), managed, 110_000, confirm)
}

// ---- managed settings that are there but cannot be read ----

#[test]
fn a_managed_file_that_cannot_be_read_refuses() {
    let t = tempfile::tempdir().unwrap();
    let cfg = t.path().join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("settings.json"),
        r#"{"crossSessionInbound":"accept"}"#,
    )
    .unwrap();
    let real = t.path().join("real.json");
    fs::write(&real, r#"{"crossSessionInbound":"accept"}"#).unwrap();

    let link = t.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let dangling = t.path().join("dangling.json");
    std::os::unix::fs::symlink(t.path().join("nowhere"), &dangling).unwrap();
    let broken = t.path().join("broken.json");
    fs::write(&broken, "{ not json").unwrap();
    let list = t.path().join("list.json");
    fs::write(&list, "[1]").unwrap();
    let big = t.path().join("big.json");
    fs::write(&big, format!("{{\"pad\":\"{}\"}}", "x".repeat(1 << 20))).unwrap();
    let dir = t.path().join("dir.json");
    fs::create_dir(&dir).unwrap();

    for p in [&link, &dangling, &broken, &list, &big, &dir] {
        assert_eq!(
            control::inbound(&cfg, t.path(), Some(p)),
            Inbound::Refuse,
            "{}",
            p.display()
        );
    }
    // Not there at all is not the same thing: the user's setting decides.
    assert_eq!(
        control::inbound(&cfg, t.path(), Some(&t.path().join("absent.json"))),
        Inbound::Accept
    );
}

#[test]
fn a_send_with_broken_managed_settings_sends_nothing() {
    let t = tempfile::tempdir().unwrap();
    let e = env(t.path());
    let managed = t.path().join("managed.json");
    fs::write(&managed, "{ not json").unwrap();
    let (_d, sock, l) = listen();
    let err = send(&e, &session(S, sock), Some(&managed), &mut |_| true).unwrap_err();
    assert!(err.contains("refuse") && err.contains("managed"), "{err}");
    assert!(l.accept().is_err(), "nothing connected");
}

// ---- the socket, checked again right before the connect ----

#[test]
fn a_socket_opened_up_while_i_was_deciding_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let e = env(t.path());
    let (_d, sock, l) = listen();
    let p = sock.clone();
    let err = send(&e, &session(S, sock), None, &mut |_| {
        fs::set_permissions(&p, fs::Permissions::from_mode(0o666)).unwrap();
        true
    })
    .unwrap_err();
    assert!(err.contains("socket"), "{err}");
    assert!(l.accept().is_err(), "nothing connected");
}

#[test]
fn a_socket_swapped_for_a_link_while_i_was_deciding_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let e = env(t.path());
    let (_d, sock, _l) = listen();
    let (_d2, other, l2) = listen();
    let p = sock.clone();
    let err = send(&e, &session(S, sock), None, &mut |_| {
        fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink(&other, &p).unwrap();
        true
    })
    .unwrap_err();
    assert!(err.contains("socket"), "{err}");
    assert!(l2.accept().is_err(), "nothing connected");
}

#[test]
fn a_socket_in_a_directory_others_can_write_to_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let e = env(t.path());
    let (d, sock, l) = listen();
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o777)).unwrap();
    let mut asked = false;
    let err = send(&e, &session(S, sock), None, &mut |_| {
        asked = true;
        true
    })
    .unwrap_err();
    assert!(err.contains("directory"), "{err}");
    assert!(!asked);
    assert!(l.accept().is_err(), "nothing connected");
}

// ---- the rate limit across sessions ----

#[test]
fn two_sessions_sent_to_at_once_cannot_both_take_the_tenth_slot() {
    let t = tempfile::tempdir().unwrap();
    let e = env(t.path());
    let audit = e.state.join("taps/control/audit.jsonl");
    fs::create_dir_all(audit.parent().unwrap()).unwrap();
    let rows: String = (0..9)
        .map(|i| {
            format!(
                "{{\"ts_ms\":{},\"via\":\"tap\",\"outcome\":\"sent\"}}\n",
                100_000 + i
            )
        })
        .collect();
    fs::write(&audit, rows).unwrap();

    // Both are at the prompt, past the first count, before either one says yes.
    let (a_asked, a_waits) = mpsc::channel::<()>();
    let (b_asked, b_waits) = mpsc::channel::<()>();
    let results: Vec<Result<String, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = [(S, a_asked, b_waits), (T, b_asked, a_waits)]
            .into_iter()
            .map(|(id, mine, theirs)| {
                let e = e.clone();
                scope.spawn(move || {
                    let (_d, sock, l) = listen();
                    l.set_nonblocking(false).unwrap();
                    let drain = std::thread::spawn(move || {
                        let (mut c, _) = l.accept().unwrap();
                        let mut s = String::new();
                        let _ = c.read_to_string(&mut s);
                    });
                    let out = send(&e, &session(id, sock), None, &mut |_| {
                        mine.send(()).unwrap();
                        theirs.recv_timeout(Duration::from_secs(10)).unwrap();
                        true
                    });
                    if out.is_ok() {
                        drain.join().unwrap();
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert!(results
        .iter()
        .any(|r| r.as_ref().is_err_and(|e| e.contains("10 a minute"))));
    let sent = fs::read_to_string(&audit).unwrap().lines().count();
    assert_eq!(sent, 10);
}
