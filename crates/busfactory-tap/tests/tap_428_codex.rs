//! #428 (part of #348): Codex sessions through an app-server daemon that is already running, and
//! its command hooks. Everything here is synthetic: the method and field names come from the
//! Codex app-server and hooks docs, no real Codex was run. The "daemon" is a thread in this test.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use busfactory_core::Redactor;
use busfactory_tap::client::Client;
use busfactory_tap::codex::{Codex, EVENTS};
use busfactory_tap::{hooks, show, tap, Env};
use serde_json::{json, Value};

const T1: &str = "0199aaaa-1111-7111-8111-111111111111";
const T2: &str = "0199bbbb-2222-7222-8222-222222222222";

fn env(tmp: &Path) -> Env {
    Env {
        state: tmp.join("state"),
        config: tmp.join("cfg"),
    }
}

fn no_claude() -> Result<Vec<u8>, String> {
    Ok(b"[]".to_vec())
}

fn frame_out(s: &mut UnixStream, opcode: u8, payload: &[u8]) {
    let mut f = vec![0x80 | opcode];
    if payload.len() < 126 {
        f.push(payload.len() as u8);
    } else {
        f.push(126);
        f.extend((payload.len() as u16).to_be_bytes());
    }
    f.extend(payload);
    let _ = s.write_all(&f);
}

/// One client frame, unmasked. A client frame that is not masked fails the test's daemon.
fn frame_in(s: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).ok()?;
    assert!(h[1] & 0x80 != 0, "a client has to mask its frames");
    let len = match h[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            s.read_exact(&mut b).ok()?;
            u16::from_be_bytes(b) as usize
        }
        127 => {
            let mut b = [0u8; 8];
            s.read_exact(&mut b).ok()?;
            u64::from_be_bytes(b) as usize
        }
        n => n as usize,
    };
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).ok()?;
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).ok()?;
    for (i, b) in p.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((h[0] & 0x0f, p))
}

/// A synthetic app-server on a unix socket: WebSocket upgrade, then JSON-RPC without the
/// `jsonrpc` field. Returns the log of every method it was asked for.
fn serve(sock: &Path) -> Arc<Mutex<Vec<Value>>> {
    let listener = UnixListener::bind(sock).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut out) = conn else { return };
            let mut r = BufReader::new(out.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            if !head.to_ascii_lowercase().contains("upgrade: websocket") {
                continue;
            }
            assert!(!head.to_ascii_lowercase().contains("origin:"), "{head}");
            out.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                .unwrap();
            while let Some((op, payload)) = frame_in(&mut r) {
                if op != 1 {
                    continue;
                }
                let v: Value = serde_json::from_slice(&payload).unwrap();
                seen.lock().unwrap().push(v.clone());
                let Some(id) = v.get("id").cloned() else {
                    continue;
                };
                let result = match v["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"userAgent": "synthetic"}),
                    "thread/loaded/list" => json!({"data": [T1, T2, "../../etc"]}),
                    "thread/read" if v["params"]["threadId"] == T1 => json!({"thread": {
                        "id": T1, "name": "fix the lexer", "cwd": "/work/lexer", "source": "cli",
                        "createdAt": 1_700_000_000, "cliVersion": "0.0.0-synthetic",
                        "preview": "PREVIEW-TEXT-NEVER-SHOWN", "status": {"type": "idle"}}}),
                    "thread/read" => {
                        // A status change arrives on its own, between a request and its answer.
                        frame_out(&mut out, 9, b"hi");
                        let note = json!({"method": "thread/status/changed", "params": {
                            "threadId": T1,
                            "status": {"type": "active", "activeFlags": ["waitingOnApproval"]}}});
                        frame_out(&mut out, 1, note.to_string().as_bytes());
                        json!({"thread": {"id": T2, "cwd": "/work/other",
                            "createdAt": 1_700_000_100, "status": {"type": "active", "activeFlags": []}}})
                    }
                    "turn/steer" => json!({"turnId": v["params"]["expectedTurnId"]}),
                    _ => json!({}),
                };
                frame_out(
                    &mut out,
                    1,
                    json!({"id": id, "result": result}).to_string().as_bytes(),
                );
            }
        }
    });
    log
}

/// A Codex home with a daemon behind it, laid out the way the daemon does it: the advertised
/// control socket is a link to the socket in a private directory.
fn daemon(tmp: &Path) -> (Codex, Arc<Mutex<Vec<Value>>>) {
    let home = tmp.join("codex");
    let private = tmp.join("s");
    for d in [&home.join("app-server-control"), &private] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(d)
            .unwrap();
    }
    let real = private.join("d.sock");
    let log = serve(&real);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(
        &real,
        home.join("app-server-control/app-server-control.sock"),
    )
    .unwrap();
    (Codex { home }, log)
}

fn methods(log: &Arc<Mutex<Vec<Value>>>) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|v| v["method"].as_str().unwrap_or("").to_owned())
        .collect()
}

/// A short temp dir: a unix socket path has about 100 bytes.
fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("t")
        .tempdir_in("/tmp")
        .unwrap()
}

#[test]
fn discovery_reads_the_loaded_threads_of_the_running_daemon_and_only_reads() {
    let tmp = tmp();
    let (codex, log) = daemon(tmp.path());
    let list = codex.discover().unwrap().unwrap();
    assert_eq!(list.len(), 2, "a thread id that is a path is skipped");
    assert_eq!(list[0].session_id, T1);
    assert_eq!(list[0].name, "fix the lexer");
    assert_eq!(list[0].cwd, "/work/lexer");
    assert_eq!(list[0].kind, "cli");
    assert_eq!(list[0].version.as_deref(), Some("0.0.0-synthetic"));
    assert_eq!(list[0].started_ms, Some(1_700_000_000_000));
    assert_eq!(list[0].state, "approval", "thread/status/changed wins");
    assert_eq!(list[1].state, "busy");
    assert!(list.iter().all(|s| s.socket.is_none()));
    assert_eq!(
        methods(&log),
        [
            "initialize",
            "initialized",
            "thread/loaded/list",
            "thread/read",
            "thread/read"
        ],
        "nothing that subscribes, resumes or starts a turn"
    );
}

#[test]
fn without_a_running_daemon_there_is_no_live_view_and_nothing_is_started() {
    let tmp = tmp();
    let codex = Codex {
        home: tmp.path().join("codex"),
    };
    let why = codex.discover().unwrap().unwrap_err();
    assert!(why.contains("no live view"), "{why}");
    assert!(!tmp.path().join("codex").exists(), "nothing was created");
    // A socket left behind by a daemon that died is the same thing.
    let dir = tmp.path().join("codex/app-server-control");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    drop(UnixListener::bind(dir.join("app-server-control.sock")).unwrap());
    let why = codex.discover().unwrap().unwrap_err();
    assert!(why.contains("no live view"), "{why}");
}

#[test]
fn a_socket_others_could_have_swapped_is_not_connected_to() {
    let tmp = tmp();
    let (codex, log) = daemon(tmp.path());
    fs::set_permissions(tmp.path().join("s"), fs::Permissions::from_mode(0o777)).unwrap();
    let why = codex.discover().unwrap().unwrap_err();
    assert!(why.contains("not trusted"), "{why}");
    assert!(methods(&log).is_empty());
}

#[test]
fn the_list_shows_codex_rows_as_watch_only_next_to_claude() {
    let tmp = tmp();
    let (codex, _) = daemon(tmp.path());
    let r = Redactor::new();
    let text = show::list_with(&env(tmp.path()), &no_claude, Some(&codex), &r).unwrap();
    assert!(text.contains("no live Claude Code sessions"), "{text}");
    let row = text.lines().find(|l| l.contains("fix the lexer")).unwrap();
    assert!(row.contains("codex") && row.contains("watch"), "{row}");
    assert!(!row.contains("send"), "{row}");
    assert!(!text.contains("PREVIEW-TEXT"), "{text}");

    // Claude Code missing does not hide the Codex rows.
    let missing = || Err::<Vec<u8>, String>("cannot run claude".into());
    let text = show::list_with(&env(tmp.path()), &missing, Some(&codex), &r).unwrap();
    assert!(
        text.contains("cannot run claude") && text.contains("fix the lexer"),
        "{text}"
    );

    // No Codex on this machine: the list is exactly the Claude one.
    let absent = Codex {
        home: tmp.path().join("absent"),
    };
    assert_eq!(
        show::list_with(&env(tmp.path()), &no_claude, Some(&absent), &r).unwrap(),
        show::list(&env(tmp.path()), &no_claude, &r).unwrap()
    );
    // Codex is there and its daemon is not: one line says why.
    fs::create_dir(tmp.path().join("absent")).unwrap();
    let text = show::list_with(&env(tmp.path()), &no_claude, Some(&absent), &r).unwrap();
    assert!(text.contains("codex: no live view"), "{text}");
}

#[test]
fn codex_hooks_go_into_hooks_json_for_its_own_events_and_come_out_again() {
    let tmp = tmp();
    let codex = Codex {
        home: tmp.path().into(),
    };
    let observe = codex.observe().unwrap();
    assert_eq!(observe.hooks_file, tmp.path().join("hooks.json"));
    assert_eq!(observe.events, EVENTS);
    assert!(!EVENTS.contains(&"PermissionRequest") && !EVENTS.contains(&"Stop"));
    let mine = "{\n  \"description\": \"mine\"\n}\n";
    fs::write(&observe.hooks_file, mine).unwrap();
    let cmd = "/x/busfactory-tap-hook.sh";
    hooks::apply(&observe.hooks_file, Some(cmd), EVENTS, &mut |_| true).unwrap();
    let v: Value = serde_json::from_slice(&fs::read(&observe.hooks_file).unwrap()).unwrap();
    let mut got: Vec<&str> = v["hooks"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "PostToolUse",
            "PreToolUse",
            "SessionStart",
            "SubagentStart",
            "SubagentStop"
        ]
    );
    assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["type"], "command");
    hooks::apply(&observe.hooks_file, None, EVENTS, &mut |_| true).unwrap();
    assert_eq!(fs::read_to_string(&observe.hooks_file).unwrap(), mine);
}

fn hook_lines() -> Vec<Value> {
    let base = |event: &str| {
        json!({"session_id": T1, "hook_event_name": event, "cwd": "/work/lexer",
            "transcript_path": "/x/rollout-2026-01-01T00-00-00-synthetic.jsonl",
            "model": "synthetic", "turn_id": "turn_1"})
    };
    let mut start = base("SessionStart");
    start["source"] = json!("startup");
    let mut pre = base("PreToolUse");
    pre["tool_name"] = json!("Bash");
    pre["tool_use_id"] = json!("call_1");
    pre["tool_input"] = json!({"command": "echo SECRET-TOOL-INPUT"});
    let mut post = base("PostToolUse");
    post["tool_name"] = json!("Bash");
    post["tool_use_id"] = json!("call_1");
    post["tool_response"] = json!({"output": "SECRET-TOOL-OUTPUT"});
    vec![start, pre, post]
}

#[test]
fn codex_hook_events_become_a_codex_tap_with_no_text_in_the_store() {
    let tmp = tmp();
    let (codex, _) = daemon(tmp.path());
    let e = env(tmp.path());
    let root = e.state.join("taps").join("codex");
    let mut t = tap::Tap::open(&root, T1, &Redactor::new()).unwrap();
    for v in hook_lines() {
        t.ingest(v.to_string().as_bytes(), SystemTime::now())
            .unwrap();
    }
    let store = fs::read_to_string(root.join(T1).join("events.jsonl")).unwrap();
    assert!(store.contains("busfactory.tap.codex"), "{store}");
    assert!(
        store.contains("tool_started") && store.contains("tool_completed"),
        "{store}"
    );
    assert!(!store.contains("SECRET-TOOL"), "{store}");
    assert!(
        tap::transcript_path(&root.join(T1)).is_none(),
        "the rollout is never read"
    );

    let r = Redactor::new();
    let text = show::tap_with(&e, &no_claude, Some(&codex), &r, "fix the lexer").unwrap();
    assert!(text.starts_with("tap codex fix the lexer"), "{text}");
    assert!(
        text.contains("hooks: ") && text.contains("observed"),
        "{text}"
    );
    assert!(
        text.contains("control: watch only") && text.contains("unverified"),
        "{text}"
    );
    assert!(text.contains("transcripts: unavailable"), "{text}");
    assert!(
        !text.contains("SECRET-TOOL") && !text.contains("PREVIEW-TEXT"),
        "{text}"
    );

    // The daemon gone: the recorded run still opens, as it is.
    let absent = Codex {
        home: tmp.path().join("absent"),
    };
    let text = show::tap_with(&e, &no_claude, Some(&absent), &r, T1).unwrap();
    assert!(text.contains("state: no live view"), "{text}");
    assert!(show::tap_with(&e, &no_claude, Some(&absent), &r, "nobody").is_err());
}

#[test]
fn sending_to_codex_is_refused_as_unverified_without_touching_the_daemon() {
    let tmp = tmp();
    let (codex, log) = daemon(tmp.path());
    let list = codex.discover().unwrap().unwrap();
    let before = methods(&log).len();
    let why = codex
        .send(
            &env(tmp.path()),
            &list[0],
            "focus on the tests",
            &Redactor::new(),
            0,
            &mut |_| panic!("nothing to confirm"),
        )
        .unwrap()
        .unwrap_err();
    assert!(
        why.contains("watch only") && why.contains("unverified"),
        "{why}"
    );
    assert_eq!(methods(&log).len(), before);
}

#[test]
fn steer_and_interrupt_speak_the_documented_methods() {
    let tmp = tmp();
    let (codex, log) = daemon(tmp.path());
    assert_eq!(
        codex.turn_steer(T1, "turn_1", "tests first").unwrap(),
        "turn_1"
    );
    codex.turn_interrupt(T1, "turn_1").unwrap();
    let sent = log.lock().unwrap().clone();
    let find = |m: &str| sent.iter().find(|v| v["method"] == m).unwrap()["params"].clone();
    assert_eq!(
        find("turn/steer"),
        json!({"threadId": T1, "expectedTurnId": "turn_1",
            "input": [{"type": "text", "text": "tests first"}]})
    );
    assert_eq!(
        find("turn/interrupt"),
        json!({"threadId": T1, "turnId": "turn_1"})
    );
}
