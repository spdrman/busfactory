//! Both ends against each other: an `Endpoint` served on a runtime of its own, a stand-in for the
//! terminal loop that answers what reaches it, and a `Link` called from the test thread the way
//! `busfactory mcp` calls it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::{AccountName, Redactor};
use busfactory_mcp::SessionLink;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::*;

const KEY: &str = "sk-test-CONTROL-0123456789abcdef";

/// What the stand-in loop saw: `connected <client>`, `call <client> <ask>`, `disconnected <client>`.
type Seen = Arc<Mutex<Vec<String>>>;

struct Live {
    _run: tempfile::TempDir,
    _rt: tokio::runtime::Runtime,
    dir: PathBuf,
    _home: busfactory_testkit::Xdg,
    seen: Seen,
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A session directory made the way the binary makes it, under a short `XDG_RUNTIME_DIR` (the
/// throwaway home's own path is too long for a socket on macOS, see #320).
fn sessions() -> (tempfile::TempDir, PathBuf) {
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    private_dir(&dir).unwrap();
    (run, dir)
}

fn info(id: &str) -> Value {
    json!({"id": id, "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": format!("2026-11-14T10:00:0{}Z", id.len() % 10)})
}

/// The stand-in loop: every call is answered with `{"ask": <debug>, "key": KEY}`, so a test can
/// see that the answer is redacted on the way out.
async fn stand_in(mut rx: mpsc::Receiver<Remote>, seen: Seen) {
    while let Some(event) = rx.recv().await {
        let line = match event {
            Remote::Connected { client } => format!("connected {client}"),
            Remote::Disconnected { client } => format!("disconnected {client}"),
            Remote::Controls { client } => format!("controls {client}"),
            Remote::Call { client, ask, reply } => {
                let said = format!("{ask:?}");
                let _ = reply.send(match &ask {
                    Ask::Command { line } if line.starts_with("/login") => {
                        Err(format!("refused {KEY}"))
                    }
                    _ => Ok(json!({"ask": said, "key": KEY})),
                });
                format!("call {client} {said}")
            }
        };
        seen.lock().unwrap().push(line);
    }
}

fn live_with(id: &str, tweak: impl FnOnce(&mut Endpoint)) -> (Live, Endpoint) {
    let home = busfactory_testkit::xdg_temp();
    let (run, dir) = sessions();
    let rt = runtime();
    let seen: Seen = Arc::default();
    let redactor = Redactor::new();
    redactor.register(&AccountName("work".into()), KEY);
    let mut ep = Endpoint::open(&dir, id, &info(id)).unwrap();
    tweak(&mut ep);
    let (tx, rx) = mpsc::channel(16);
    rt.spawn(stand_in(rx, seen.clone()));
    {
        let _in = rt.enter();
        ep.serve(tx, redactor).unwrap();
    }
    (
        Live {
            _run: run,
            _rt: rt,
            dir,
            _home: home,
            seen,
        },
        ep,
    )
}

fn live(id: &str) -> (Live, Endpoint) {
    live_with(id, |_| {})
}

fn wait_for(seen: &Seen, what: &str) -> bool {
    for _ in 0..100 {
        if seen.lock().unwrap().iter().any(|l| l.contains(what)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

/// A raw connection that says `hello` with `token`, and the first line it gets back.
fn raw_hello(socket: &Path, token: &str) -> (UnixStream, Value) {
    let mut s = UnixStream::connect(socket).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(
        s,
        "{}",
        json!({"hello": 1, "token": token, "client": "raw"})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    (s, serde_json::from_str(&line).unwrap_or(Value::Null))
}

#[test]
fn the_socket_token_and_info_are_private_and_gone_after_drop() {
    let (l, ep) = live("01JCAAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(mode(&l.dir), 0o700);
    for path in [ep.socket(), ep.token_file(), ep.info_file()] {
        assert!(path.starts_with(&l.dir), "{}", path.display());
        assert_eq!(mode(&path), 0o600, "{}", path.display());
    }
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    assert_eq!(token.trim().len(), 64, "32 random bytes as hex");
    let (socket, token_file, info_file) = (ep.socket(), ep.token_file(), ep.info_file());
    drop(ep);
    for path in [socket, token_file, info_file] {
        assert!(!path.exists(), "{} is left behind", path.display());
    }
    drop(l);
}

#[test]
fn a_stale_socket_from_a_crash_is_replaced_and_swept() {
    let (_run, dir) = sessions();
    // A session that died without cleaning up: its socket file is there but nobody listens.
    for stale in ["01JCSTALE0000000000000000A", "01JCSTALE0000000000000000B"] {
        let listener =
            std::os::unix::net::UnixListener::bind(dir.join(format!("{stale}.sock"))).unwrap();
        drop(listener);
        std::fs::write(dir.join(format!("{stale}.token")), "x").unwrap();
        std::fs::write(dir.join(format!("{stale}.json")), info(stale).to_string()).unwrap();
    }
    // The same id comes back (a resumed session) and a new one starts: both open.
    let again = Endpoint::open(
        &dir,
        "01JCSTALE0000000000000000A",
        &info("01JCSTALE0000000000000000A"),
    )
    .unwrap();
    assert!(again.socket().exists());
    let other = Endpoint::open(
        &dir,
        "01JCNEW0000000000000000000",
        &info("01JCNEW0000000000000000000"),
    )
    .unwrap();
    // The other stale session's files were swept on the way.
    for ext in ["sock", "token", "json"] {
        assert!(
            !dir.join(format!("01JCSTALE0000000000000000B.{ext}"))
                .exists(),
            "{ext}"
        );
    }
    // And a live one is never swept or taken over.
    let rt = runtime();
    let (tx, _rx) = mpsc::channel(4);
    {
        let _in = rt.enter();
        let mut other = other;
        other.serve(tx, Redactor::new()).unwrap();
        let err = Endpoint::open(&dir, "01JCNEW0000000000000000000", &info("x")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse, "{err}");
        let _third = Endpoint::open(&dir, "01JCTHIRD00000000000000000", &info("y")).unwrap();
        assert!(other.socket().exists());
    }
    drop(again);
}

#[test]
fn a_connection_without_the_right_token_is_refused_and_never_reaches_the_session() {
    let (l, ep) = live("01JCTOKEN0000000000000000A");
    let (_s, answer) = raw_hello(&ep.socket(), "not-the-token");
    assert_eq!(answer["ok"], false, "{answer}");
    let (_s, answer) = raw_hello(&ep.socket(), "");
    assert_eq!(answer["ok"], false, "{answer}");
    // Garbage before a hello, and nothing at all, are closed too.
    let mut s = UnixStream::connect(ep.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    writeln!(s, "{}", json!({"id": 1, "op": "status"})).unwrap();
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    assert!(!line.contains("\"ok\":true"), "{line}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        l.seen.lock().unwrap().is_empty(),
        "{:?}",
        l.seen.lock().unwrap()
    );
    // The real token gets in.
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (_s, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["session"], "01JCTOKEN0000000000000000A");
}

#[test]
fn a_peer_that_is_another_user_is_refused() {
    let (l, ep) = live_with("01JCPEER00000000000000000A", |ep| {
        ep.uid = ep.uid.wrapping_add(1)
    });
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let mut s = UnixStream::connect(ep.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = writeln!(
        s,
        "{}",
        json!({"hello": 1, "token": token.trim(), "client": "raw"})
    );
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    assert!(!line.contains("\"ok\":true"), "{line}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        l.seen.lock().unwrap().is_empty(),
        "{:?}",
        l.seen.lock().unwrap()
    );
}

mod j474;
mod j476;
mod j479;
mod j492;
mod j551;
mod j553;
mod journey_800_3;

#[test]
fn one_client_controls_the_session_at_a_time() {
    // #479: every client that passes the checks stays connected; the controller slot is the one
    // thing that is one at a time (it used to be the connection itself).
    let (l, ep) = live("01JCONE00000000000000000AA");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (mut first, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], true);
    let mut first_reader = BufReader::new(first.try_clone().unwrap());
    let took = ask_line(
        &mut first,
        &mut first_reader,
        json!({"id": 1, "op": "send", "text": "go"}),
    );
    assert_eq!(took["ok"], true, "{took}");
    // The same name twice is refused at hello.
    let (_dup, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(
        answer["error"].as_str().unwrap().contains("--client-name"),
        "{answer}"
    );
    // Another name connects, and is refused only when it tries to control.
    let mut second = UnixStream::connect(ep.socket()).unwrap();
    second
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    writeln!(
        second,
        "{}",
        json!({"hello": 1, "token": token.trim(), "client": "other"})
    )
    .unwrap();
    let mut second_reader = BufReader::new(second.try_clone().unwrap());
    let mut line = String::new();
    second_reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"ok\":true"), "{line}");
    let refused = ask_line(
        &mut second,
        &mut second_reader,
        json!({"id": 1, "op": "send", "text": "me too"}),
    );
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("another client (raw)"),
        "{refused}"
    );
    // Once the first one goes, the slot is free and the session saw both ends of the first.
    drop((first, first_reader));
    assert!(
        wait_for(&l.seen, "disconnected raw"),
        "{:?}",
        l.seen.lock().unwrap()
    );
    let took = ask_line(
        &mut second,
        &mut second_reader,
        json!({"id": 2, "op": "send", "text": "now me"}),
    );
    assert_eq!(took["ok"], true, "{took}");
    assert!(
        wait_for(&l.seen, "controls raw") && wait_for(&l.seen, "controls other"),
        "{:?}",
        l.seen.lock().unwrap()
    );
}

#[test]
fn a_line_past_the_cap_is_refused_and_the_connection_closed() {
    let (l, ep) = live("01JCSIZE00000000000000000A");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (mut s, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], true);
    let big = json!({"id": 1, "op": "send", "text": "a".repeat(LINE_MAX)});
    let _ = writeln!(s, "{big}");
    let mut line = String::new();
    let _ = BufReader::new(s.try_clone().unwrap()).read_line(&mut line);
    assert!(
        line.contains("\"ok\":false") && line.contains("bytes"),
        "{line}"
    );
    assert!(wait_for(&l.seen, "disconnected raw"));
    assert!(
        !l.seen.lock().unwrap().iter().any(|x| x.starts_with("call")),
        "nothing reached the session"
    );
}

#[test]
fn past_the_rate_limit_a_change_is_answered_with_an_error() {
    let (l, ep) = live("01JCRATE00000000000000000A");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (mut s, _) = raw_hello(&ep.socket(), token.trim());
    let mut reader = BufReader::new(s.try_clone().unwrap());
    let mut errors = 0;
    for i in 0..CHANGES_PER_MINUTE + 3 {
        writeln!(s, "{}", json!({"id": i, "op": "send", "text": "go"})).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], i);
        if v["ok"] == false {
            assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
            errors += 1;
        }
    }
    assert_eq!(errors, 3);
    // A read is not a change.
    writeln!(s, "{}", json!({"id": 99, "op": "status"})).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"ok\":true"), "{line}");
    let calls = l
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|x| x.starts_with("call"))
        .count() as u32;
    assert_eq!(calls, CHANGES_PER_MINUTE + 1);
}

#[test]
fn stop_reports_are_not_session_changes_and_do_not_use_up_the_change_limit() {
    let (_l, ep) = live("01JCSTEPS0000000000000000A");
    let (mut s, mut r) = hello(&ep);
    for i in 0..CHANGES_PER_MINUTE * 2 {
        let op = if i % 2 == 0 {
            json!({"id": i, "op": "stop_ack", "token": "st-1"})
        } else {
            json!({"id": i, "op": "stop_tool_call", "token": "st-1", "name": "Read"})
        };
        let v = ask_line(&mut s, &mut r, op);
        assert_eq!(v["ok"], true, "report {i} was limited: {v}");
    }
    // The stop's own result is a change and still has its full allowance.
    let v = ask_line(
        &mut s,
        &mut r,
        json!({"id": 99, "op": "stop_result", "token": "st-1", "status": "done", "summary": "ok"}),
    );
    assert_eq!(v["ok"], true, "{v}");
}

#[test]
fn the_link_round_trips_and_every_answer_is_redacted() {
    let (l, ep) = live("01JCLINK00000000000000000A");
    let link = Link::new(l.dir.clone(), None);
    assert_eq!(link.target().unwrap(), "01JCLINK00000000000000000A");
    let got = link
        .call("editor", json!({"op": "send", "text": "fix it"}))
        .unwrap();
    assert!(got["ask"].as_str().unwrap().contains("fix it"), "{got}");
    assert!(!got.to_string().contains(KEY), "{got}");
    let why = link
        .call(
            "editor",
            json!({"op": "command", "line": "/login anthropic"}),
        )
        .unwrap_err();
    assert!(!why.contains(KEY), "{why}");
    for request in [
        json!({"op": "status"}),
        json!({"op": "cancel", "shift": "search"}),
        json!({"op": "transcript"}),
        json!({"op": "permission", "prompt": "x", "decision": "deny"}),
    ] {
        link.call("editor", request.clone())
            .unwrap_or_else(|e| panic!("{request}: {e}"));
    }
    let seen = l.seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter()
            .filter(|x| x.starts_with("connected editor"))
            .count(),
        1,
        "one connection for every call: {seen:?}"
    );
    assert!(link.call("editor", json!({"op": "reboot"})).is_err());
    drop(link);
    assert!(wait_for(&l.seen, "disconnected editor"));
    drop(ep);
}

#[test]
fn j495_the_transcript_request_carries_limit_and_since_to_the_ask() {
    let (l, _ep) = live("01JCLINK00000000000000000B");
    let link = Link::new(l.dir.clone(), None);
    let got = link
        .call(
            "editor",
            json!({"op": "transcript", "limit": 5, "since": 1796863100042_i64}),
        )
        .unwrap();
    let ask = got["ask"].as_str().unwrap();
    assert!(ask.contains("limit: Some(5)"), "{ask}");
    assert!(ask.contains("since: Some(1796863100042)"), "{ask}");
}

#[test]
fn a_key_the_op_does_not_read_is_refused_and_never_reaches_the_session() {
    let (l, _ep) = live("01JCLINK00000000000000000C");
    let link = Link::new(l.dir.clone(), None);
    let refused = link
        .call("editor", json!({"op": "transcript", "run": "R1"}))
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("unknown key") && refused.contains("run"),
        "{refused}"
    );
    let refused = link
        .call(
            "editor",
            json!({"op": "cancel", "shift": "R1", "run": "R1"}),
        )
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("unknown key") && refused.contains("run"),
        "{refused}"
    );
    let kept = link
        .call(
            "editor",
            json!({"op": "transcript", "shift": "R1", "limit": 5, "since": 1}),
        )
        .unwrap();
    assert!(
        kept["ask"].as_str().unwrap().contains("limit: Some(5)"),
        "{kept}"
    );
}

#[test]
fn j531_the_attached_run_requests_reach_the_session_as_their_own_asks() {
    let (l, _ep) = live("01JCLINK00000000000000000D");
    let link = Link::new(l.dir.clone(), None);
    let ask = |req: Value| {
        link.call("editor", req).unwrap()["ask"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let run = ask(json!({"op": "attached_route_run", "name": "all-attached", "input": "go"}));
    assert!(
        run.starts_with("AttachedRouteRun") && run.contains("all-attached") && run.contains("go"),
        "{run}"
    );
    assert!(ask(json!({"op": "attached_journey_status"}))
        .contains("AttachedJourneyStatus { journey: None }"));
    assert!(
        ask(json!({"op": "attached_journey_status", "journey": "run-01A"})).contains("run-01A")
    );
    assert!(
        ask(json!({"op": "attached_journey_cancel", "journey": "run-01A"}))
            .starts_with("AttachedJourneyCancel")
    );
    assert!(ask(
        json!({"op": "attached_journey_resume", "journey_id": "01JCRUN0000000000000000001"})
    )
    .starts_with("AttachedJourneyResume"));
    let resumed = ask(
        json!({"op": "attached_journey_resume", "journey_id": "j", "reconcile": [{"stop": "find", "applied": true}]}),
    );
    assert!(resumed.contains("(\"find\", true)"), "{resumed}");
    // The fields are required where the ask needs them.
    assert!(link
        .call("editor", json!({"op": "attached_route_run"}))
        .is_err());
    assert!(link
        .call("editor", json!({"op": "attached_journey_cancel"}))
        .is_err());
    assert!(link
        .call("editor", json!({"op": "attached_journey_resume"}))
        .is_err());
}

#[test]
fn j531_an_attached_run_request_does_not_take_the_controller_slot() {
    let (l, _ep) = live("01JCLINK00000000000000000E");
    let link = Link::new(l.dir.clone(), None);
    link.call("editor", json!({"op": "attached_route_run", "name": "w"}))
        .unwrap();
    assert!(
        !l.seen
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.starts_with("controls editor")),
        "attach never takes the slot: {:?}",
        l.seen.lock().unwrap()
    );
}

#[test]
fn j518_the_present_request_carries_the_diagram_to_the_ask() {
    let (l, _ep) = live("01JCLINK00000000000000000C");
    let link = Link::new(l.dir.clone(), None);
    let got = link
        .call(
            "editor",
            json!({"op": "present", "title": "t", "flow": {"name": "fan-out"}}),
        )
        .unwrap();
    let ask = got["ask"].as_str().unwrap();
    assert!(
        ask.contains("flow: Some") && ask.contains("fan-out"),
        "{ask}"
    );
}

#[test]
fn without_an_id_the_link_takes_the_only_live_session_and_refuses_when_there_are_several() {
    let (_run, dir) = sessions();
    let rt = runtime();
    let none = Link::new(dir.clone(), None);
    assert!(
        none.target().unwrap_err().contains("no live"),
        "{}",
        none.target().unwrap_err()
    );

    let mut endpoints = Vec::new();
    for id in ["01JCMANY00000000000000000A", "01JCMANY00000000000000000B"] {
        let mut ep = Endpoint::open(&dir, id, &info(id)).unwrap();
        let (tx, rx) = mpsc::channel(4);
        rt.spawn(stand_in(rx, Arc::default()));
        let _in = rt.enter();
        ep.serve(tx, Redactor::new()).unwrap();
        endpoints.push(ep);
        let one = Link::new(dir.clone(), None);
        if endpoints.len() == 1 {
            assert_eq!(one.target().unwrap(), id);
        } else {
            let why = one.target().unwrap_err();
            assert!(
                why.contains("01JCMANY00000000000000000A")
                    && why.contains("01JCMANY00000000000000000B"),
                "{why}"
            );
            assert!(why.contains("--session"), "{why}");
        }
    }
    // `--session <id>` picks one, and an id that is not live is refused.
    let picked = Link::new(dir.clone(), Some("01JCMANY00000000000000000B".into()));
    assert_eq!(picked.target().unwrap(), "01JCMANY00000000000000000B");
    assert!(picked.call("editor", json!({"op": "status"})).is_ok());
    let gone = Link::new(dir.clone(), Some("01JCNOPE00000000000000000A".into()));
    assert!(gone.target().is_err());
    let listed = none.list().unwrap();
    let ids: Vec<&str> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        ["01JCMANY00000000000000000A", "01JCMANY00000000000000000B"]
    );
    // A session that ended is no longer listed.
    endpoints.remove(0);
    let listed = none.list().unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(none.target().unwrap(), "01JCMANY00000000000000000B");
}

#[test]
fn a_session_directory_that_is_not_private_is_refused() {
    let home = busfactory_testkit::xdg_temp();
    let dir = home.path().join("open");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(private_dir(&dir).is_err());
    assert!(Endpoint::open(&dir, "01JCOPEN00000000000000000A", &info("x")).is_err());
    let link = Link::new(dir, None);
    assert!(link.target().is_err());
}

// ---- Review of #276 -------------------------------------------------------------------------

/// `chown` needs root, which the test containers are. Elsewhere the owner cases are skipped
/// with a line saying so; the mode cases still run.
fn chown_to_stranger(path: &Path) -> bool {
    match std::os::unix::fs::chown(path, Some(4242), Some(4242)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("skipping the owner case for {}: {e}", path.display());
            false
        }
    }
}

#[test]
fn every_directory_on_the_way_to_the_sockets_has_to_be_private_and_mine() {
    // The tmp fallback: `<tmp>/busfactory-<uid>/sessions`, with <tmp> shared like /tmp.
    let home = busfactory_testkit::xdg_temp();
    let tmp = home.path().join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let dir = runtime_dir(None, &tmp, &tmp);
    let parent = dir.parent().unwrap().to_owned();
    // Somebody else made the parent first, open to everyone: refused, never repaired.
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(private_dir(&dir).is_err(), "an open parent was accepted");
    assert!(Endpoint::open(&dir, "01JCPARENT000000000000000A", &info("x")).is_err());
    assert_eq!(mode(&parent), 0o777, "a parent that fails is not repaired");
    // Private but another user's.
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    if chown_to_stranger(&parent) {
        assert!(
            private_dir(&dir).is_err(),
            "a parent of another user was accepted"
        );
        assert!(Link::new(dir.clone(), None).target().is_err());
    }
    // A shared directory above it that is open without the sticky bit is refused too.
    let home = busfactory_testkit::xdg_temp();
    let open = home.path().join("open");
    std::fs::create_dir_all(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(
        private_dir(&runtime_dir(None, &open, &open)).is_err(),
        "a parent anyone can rename in was accepted"
    );
    // The good case: made fresh under a sticky shared directory, every level 0700 and mine.
    let fresh = runtime_dir(None, &tmp.join("again"), &tmp.join("again"));
    std::fs::create_dir_all(tmp.join("again")).unwrap();
    std::fs::set_permissions(tmp.join("again"), std::fs::Permissions::from_mode(0o1777)).unwrap();
    private_dir(&fresh).unwrap();
    assert_eq!(mode(&fresh), 0o700);
    assert_eq!(mode(fresh.parent().unwrap()), 0o700);
}

#[test]
fn a_sessions_directory_of_another_user_is_refused() {
    let (_run, dir) = sessions();
    if chown_to_stranger(&dir) {
        assert!(private_dir(&dir).is_err());
        assert!(Endpoint::open(&dir, "01JCOWNER0000000000000000A", &info("x")).is_err());
        assert!(Link::new(dir, None).target().is_err());
    }
}

#[test]
fn the_link_checks_the_socket_its_peer_and_the_token_file() {
    // A token file others can read is not used.
    let (l, ep) = live("01JCLINKCHK00000000000000A");
    std::fs::set_permissions(ep.token_file(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let why = Link::new(l.dir.clone(), None)
        .call("editor", json!({"op": "status"}))
        .unwrap_err();
    assert!(why.contains("token"), "{why}");
    assert!(!l
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|x| x.starts_with("connected")));
    drop(ep);
    // A peer that is not this user is not talked to (the link's own peer check).
    let (l, ep) = live("01JCLINKCHK00000000000000B");
    let mut link = Link::new(l.dir.clone(), None);
    link.uid = link.uid.wrapping_add(1);
    let why = link.call("editor", json!({"op": "status"})).unwrap_err();
    assert!(
        why.contains("not this user") || why.contains("owned"),
        "{why}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !l.seen
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.starts_with("connected")),
        "the token went out"
    );
    drop(ep);
}

fn hello(ep: &Endpoint) -> (UnixStream, BufReader<UnixStream>) {
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (s, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], true, "{answer}");
    let r = BufReader::new(s.try_clone().unwrap());
    (s, r)
}

fn ask_line(s: &mut UnixStream, r: &mut BufReader<UnixStream>, v: Value) -> Value {
    writeln!(s, "{v}").unwrap();
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn past_sixty_lines_a_minute_a_read_is_refused_too() {
    let (_l, ep) = live("01JCLINES0000000000000000A");
    let (mut s, mut r) = hello(&ep);
    let mut refused = 0;
    for i in 0..LINES_PER_MINUTE + 2 {
        let v = ask_line(&mut s, &mut r, json!({"id": i, "op": "status"}));
        if v["ok"] == false {
            assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
            refused += 1;
        }
    }
    assert_eq!(refused, 2);
}

#[test]
fn reconnecting_does_not_reset_the_limits() {
    let (l, ep) = live("01JCRECON0000000000000000A");
    for i in 0..CHANGES_PER_MINUTE {
        let (mut s, mut r) = hello(&ep);
        let v = ask_line(&mut s, &mut r, json!({"id": i, "op": "send", "text": "go"}));
        assert_eq!(v["ok"], true, "{v}");
        drop((s, r));
        assert!(wait_for(&l.seen, "disconnected raw"));
        l.seen.lock().unwrap().clear();
    }
    let (mut s, mut r) = hello(&ep);
    let v = ask_line(
        &mut s,
        &mut r,
        json!({"id": 99, "op": "send", "text": "one more"}),
    );
    assert_eq!(v["ok"], false, "a new connection got a fresh limit: {v}");
    assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
}

#[test]
fn a_connection_that_never_says_hello_is_closed_within_seconds() {
    let (_l, ep) = live("01JCSILENT000000000000000A");
    let s = UnixStream::connect(ep.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let began = std::time::Instant::now();
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    assert!(
        began.elapsed() < Duration::from_secs(7),
        "held open for {:?}",
        began.elapsed()
    );
    assert!(!line.contains("\"ok\":true"), "{line}");
}

#[test]
fn an_idle_client_gives_up_the_session() {
    let (l, ep) = live_with("01JCIDLE00000000000000000A", |ep| {
        ep.idle = Duration::from_millis(300)
    });
    let (_s, _r) = hello(&ep);
    assert!(
        wait_for(&l.seen, "disconnected raw"),
        "an idle client kept the slot: {:?}",
        l.seen.lock().unwrap()
    );
    // The slot is free again.
    let (_s2, _r2) = hello(&ep);
}

#[test]
fn a_storm_of_silent_connections_is_capped_and_the_session_recovers() {
    let (_l, ep) = live("01JCSTORM0000000000000000A");
    let mut silent = Vec::new();
    for _ in 0..PENDING_MAX + 8 {
        let s = UnixStream::connect(ep.socket()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        silent.push(s);
    }
    // The ones past the cap are closed at once rather than held.
    let began = std::time::Instant::now();
    let mut closed = 0;
    for s in silent.iter().rev().take(8) {
        let mut line = String::new();
        let n = BufReader::new(s.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap_or(0);
        if n == 0 || line.contains("busy") {
            closed += 1;
        }
    }
    assert_eq!(closed, 8);
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    drop(silent);
    std::thread::sleep(Duration::from_millis(200));
    let (_s, _r) = hello(&ep);
}

#[test]
fn two_sessions_starting_together_never_sweep_each_other() {
    let (_run, dir) = sessions();
    for round in 0..40 {
        let ids = [
            format!("01JCRACE{round:02}00000000000000A"),
            format!("01JCRACE{round:02}00000000000000B"),
        ];
        let opened: Vec<Endpoint> = std::thread::scope(|s| {
            let hs: Vec<_> = ids
                .iter()
                .map(|id| {
                    let dir = dir.clone();
                    s.spawn(move || Endpoint::open(&dir, id, &info(id)).unwrap())
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for ep in &opened {
            assert!(
                ep.socket().exists(),
                "round {round}: {} was swept",
                ep.socket().display()
            );
            assert!(
                ep.token_file().exists() && ep.info_file().exists(),
                "round {round}"
            );
        }
    }
}

#[test]
fn dropping_an_endpoint_never_removes_a_socket_it_did_not_make() {
    let (_run, dir) = sessions();
    let ep = Endpoint::open(&dir, "01JCMINE00000000000000000A", &info("x")).unwrap();
    // Somebody replaced the file at our path (a new session with the same id after a sweep).
    std::fs::remove_file(ep.socket()).unwrap();
    let theirs = std::os::unix::net::UnixListener::bind(ep.socket()).unwrap();
    let path = ep.socket();
    drop(ep);
    assert!(path.exists(), "the other socket was removed");
    drop(theirs);
}

/// A socket file that is mine (chowned) but served by another uid: the link refuses before it
/// reads or sends the token. The owner check passes here, so only the peer-credential check can
/// refuse. Needs root (chown), skipped otherwise like the other owner cases.
#[test]
fn the_link_refuses_a_socket_of_mine_served_by_another_uid() {
    if uid() != 0 {
        eprintln!("skipping the peer case: needs root");
        return;
    }
    let (l, ep) = live("01JCREVLINKPEER00000000000");
    std::os::unix::fs::chown(ep.socket(), Some(4243), Some(4243)).unwrap();
    let mut link = Link::new(l.dir.clone(), None);
    link.uid = 4243;
    let why = link.call("editor", json!({"op": "status"})).unwrap_err();
    assert!(
        why.contains("not this user"),
        "the peer check did not fire: {why}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !l.seen
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.starts_with("connected")),
        "the token went out"
    );
    drop(ep);
}

// ---- #320: the socket path has to fit sun_path on macOS too ---------------------------------

/// A shared directory like `/tmp`: mine, mode 1777, short.
fn short_base() -> tempfile::TempDir {
    let base = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    std::fs::set_permissions(base.path(), std::fs::Permissions::from_mode(0o1777)).unwrap();
    base
}

/// A shared temp directory of `len` characters, like macOS's `/var/folders/xx/.../T` (49), or
/// the test root plus a name where the root is already longer than that.
fn long_tmp(home: &busfactory_testkit::Xdg, len: usize) -> PathBuf {
    let root = home.path().display().to_string().len();
    let tmp = home
        .path()
        .join("t".repeat(len.saturating_sub(root + 1).max(1)));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
    assert!(tmp.as_os_str().len() >= len);
    tmp
}

const ID_36: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

#[test]
fn issue_320_a_macos_length_temp_dir_opens_and_the_socket_fits_sun_path() {
    // The root of a test home is long on a Mac and short on Linux, so the temp dir is padded to
    // at least 49 characters and the test means the same on both.
    let home = busfactory_testkit::xdg_temp();
    let tmp = long_tmp(&home, 49);
    let short = short_base();
    let dir = runtime_dir(None, &tmp, short.path());
    let ep = Endpoint::open(&dir, ID_36, &info("x"))
        .unwrap_or_else(|e| panic!("open in {} failed: {e}", dir.display()));
    let sock = ep.socket();
    assert!(
        sock.as_os_str().len() < 100,
        "{} is {} bytes, past what sun_path takes",
        sock.display(),
        sock.as_os_str().len()
    );
    assert!(sock.exists());
}

#[test]
fn issue_320_a_default_that_fits_is_kept() {
    let tmp = Path::new("/tmp");
    let dir = runtime_dir(None, tmp, Path::new("/elsewhere"));
    assert_eq!(
        dir,
        tmp.join(format!("busfactory-{}", uid())).join("sessions")
    );
}

#[test]
fn issue_320_xdg_runtime_dir_still_wins_however_long_the_temp_dir_is() {
    let home = busfactory_testkit::xdg_temp();
    let tmp = long_tmp(&home, 49);
    let short = short_base();
    let run = Path::new("/run/user/1000");
    let dir = runtime_dir(Some(run.as_os_str()), &tmp, short.path());
    assert_eq!(dir, run.join("busfactory").join("sessions"));
    // A relative one is still ignored, so the fallback applies.
    let dir = runtime_dir(Some(OsStr::new("run")), &tmp, short.path());
    assert!(dir.starts_with(short.path()), "{}", dir.display());
}

#[test]
fn issue_320_the_fallback_dir_gets_the_same_checks_as_the_default() {
    let home = busfactory_testkit::xdg_temp();
    let tmp = long_tmp(&home, 49);
    let short = short_base();
    let dir = runtime_dir(None, &tmp, short.path());
    assert!(
        dir.starts_with(short.path()),
        "{} is not under the short base",
        dir.display()
    );
    let parent = dir.parent().unwrap().to_owned();
    // Somebody else made the per-user directory first, open to everyone: refused, not repaired.
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(private_dir(&dir).is_err(), "an open parent was accepted");
    assert!(Endpoint::open(&dir, ID_36, &info("x")).is_err());
    assert_eq!(mode(&parent), 0o777, "a parent that fails is not repaired");
    // Private but another user's.
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    if chown_to_stranger(&parent) {
        assert!(
            private_dir(&dir).is_err(),
            "a parent of another user was accepted"
        );
    }
    // A short base anyone can rename in is refused.
    let open = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    std::fs::set_permissions(open.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let dir = runtime_dir(None, &tmp, open.path());
    assert!(dir.starts_with(open.path()), "{}", dir.display());
    assert!(
        private_dir(&dir).is_err(),
        "a base without the sticky bit was accepted"
    );
    // The good case: every level 0700 and mine.
    let fresh = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    std::fs::set_permissions(fresh.path(), std::fs::Permissions::from_mode(0o1777)).unwrap();
    let dir = runtime_dir(None, &tmp, fresh.path());
    assert!(dir.starts_with(fresh.path()), "{}", dir.display());
    private_dir(&dir).unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(dir.parent().unwrap()), 0o700);
}

#[test]
fn issue_320_the_threshold_is_exactly_where_the_socket_stops_fitting() {
    // `<tmp>/busfactory-<uid>/sessions` is kept up to 38 bytes (38 + 1 + 40 + 21 = 100) and falls back
    // at 39, whatever the host's own paths are like.
    let fixed = format!("/busfactory-{}/sessions", uid()).len();
    let short = Path::new("/tmp");
    for (len, kept) in [(38, true), (39, false)] {
        let tmp = PathBuf::from(format!("/{}", "t".repeat(len - fixed - 1)));
        let dir = runtime_dir(None, &tmp, short);
        assert_eq!(dir.as_os_str().len() == len, kept, "{}", dir.display());
        assert_eq!(dir.starts_with(&tmp), kept, "{}", dir.display());
    }
}

struct Recorder(Mutex<Vec<Value>>);

impl SessionLink for Recorder {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({ "sessions": [] }))
    }

    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }

    fn call(&self, _: &str, request: Value) -> Result<Value, String> {
        self.0.lock().unwrap().push(request);
        Ok(json!({ "accepted": true }))
    }
}

#[test]
fn every_request_a_tool_sends_carries_only_keys_its_op_reads() {
    let home = busfactory_testkit::xdg_temp();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut caps = busfactory_mcp::Caps::default();
    for cap in busfactory_core::mcp_caps::ALL {
        caps.allow(cap).unwrap();
    }
    let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
    let server = busfactory_mcp::Server::new(
        caps,
        project,
        &home.paths,
        Some(home.path().join("home")),
        Redactor::new(),
    )
    .unwrap()
    .with_session(recorder.clone());
    let mut at = std::time::Instant::now();
    for tool in server.tools() {
        let properties = tool
            .input_schema
            .get("properties")
            .and_then(|p| p.as_object())
            .cloned()
            .unwrap_or_default();
        let required: Vec<String> = tool
            .input_schema
            .get("required")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        for keys in [required.clone(), properties.keys().cloned().collect()] {
            let args: serde_json::Map<String, Value> = keys
                .iter()
                .map(|k| {
                    let value = match properties[k]["type"].as_str() {
                        Some("array") => json!([]),
                        Some("integer" | "number") => json!(1),
                        Some("boolean") => json!(true),
                        Some("object") => json!({}),
                        _ if k == "journey_id" => json!("0194a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b"),
                        _ => json!("x"),
                    };
                    (k.clone(), value)
                })
                .collect();
            at += Duration::from_secs(120);
            let _ = server.call(None, &tool.name, Some(args), at);
        }
    }
    let sent = recorder.0.lock().unwrap().clone();
    let mut ops = std::collections::BTreeSet::new();
    let mut wrong = Vec::new();
    for request in &sent {
        let op = request["op"].as_str().unwrap_or_default();
        ops.insert(op.to_owned());
        let Some(reads) = endpoint::op_keys(op) else {
            wrong.push(format!("{op}: the endpoint has no such op"));
            continue;
        };
        for key in request.as_object().unwrap().keys() {
            if key != "op" && !reads.contains(&key.as_str()) {
                wrong.push(format!(
                    "{op}: a tool sends {key}, the endpoint reads {reads:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(ops.len() >= 10, "only these ops were sent: {ops:?}");
    let never: Vec<String> = [
        "status",
        "send",
        "command",
        "cancel",
        "transcript",
        "permission",
    ]
    .into_iter()
    .filter(|op| !ops.contains(*op))
    .map(str::to_owned)
    .collect();
    assert!(never.is_empty(), "no tool sent {never:?}");
    let table = [
        "status",
        "next_stop",
        "transcript",
        "send",
        "command",
        "cancel",
        "permission",
        "attach",
        "resume",
        "stop_result",
        "stop_ack",
        "stop_tool_call",
        "attached_route_run",
        "attached_journey_status",
        "attached_journey_cancel",
        "attached_journey_resume",
        "capability",
        "capabilities",
        "tool",
        "present",
    ];
    let unsent: Vec<String> = table
        .into_iter()
        .flat_map(|op| endpoint::op_keys(op).unwrap().iter().map(move |k| (op, *k)))
        .filter(|(op, key)| !sent.iter().any(|r| r["op"] == *op && r.get(*key).is_some()))
        .map(|(op, key)| format!("{op}.{key}"))
        .collect();
    let needs_an_accepted_attachment_or_an_earlier_answer = [
        "attach.claim",
        "resume.client_token",
        "stop_result.token",
        "stop_result.status",
        "stop_result.summary",
        "stop_result.input_tokens",
        "stop_result.output_tokens",
        "stop_result.model",
        "capability.client_token",
        "capability.capability",
        "capability.on",
        "present.claim",
        "present.flow",
    ];
    assert_eq!(unsent, needs_an_accepted_attachment_or_an_earlier_answer);
}

#[test]
fn issue_800_two_first_starts_at_once_both_get_the_private_folder() {
    for _ in 0..200 {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("busfactory").join("live");
        let gate = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    gate.wait();
                    private_dir(&dir).unwrap();
                });
            }
        });
    }
}
