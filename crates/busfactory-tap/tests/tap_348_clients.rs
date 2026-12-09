//! #348 phase 3b: Gemini, Antigravity, Kimi, Copilot, Cursor and Qwen, watch only at most.
//! Everything here is synthetic: command output, file and field names come from the vendors' docs
//! (and Qwen's source), and no real CLI was run.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use busfactory_core::Redactor;
use busfactory_tap::client::Client;
use busfactory_tap::others::{Kind, Other};
use busfactory_tap::{hooks, show, tap, Env};
use serde_json::{json, Value};

const G: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const Q: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const K1: &str = "session_cccccccc-3333-4333-8333-333333333333";
const K2: &str = "session_dddddddd-4444-4444-8444-444444444444";

fn env(tmp: &Path) -> Env {
    Env {
        state: tmp.join("state"),
        config: tmp.join("cfg"),
    }
}

/// The two list commands, and nothing else: any other call fails the test.
fn run(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    match (program, args) {
        ("gemini", ["--list-sessions"]) => Ok(format!(
            "Available sessions for this project (1):\n\n  1. SECRET first prompt [x] (2 days ago) [{G}]\n"
        )
        .into_bytes()),
        ("qwen", ["sessions", "list", "--json"]) => Ok(format!(
            "{}\n",
            json!({"sessionId": Q, "cwd": "/work/q", "prompt": "SECRET prompt", "customTitle": null})
        )
        .into_bytes()),
        other => panic!("ran {other:?}"),
    }
}

fn client(kind: Kind, home: &Path) -> Other {
    Other {
        kind,
        home: home.to_owned(),
        run,
    }
}

fn kimi_home(tmp: &Path) -> std::path::PathBuf {
    let home = tmp.join("kimi");
    fs::create_dir_all(home.join("locks/sessions")).unwrap();
    let line = |id: &str, dir: &str| {
        json!({"sessionId": id, "sessionDir": "/x", "workDir": dir}).to_string() + "\n"
    };
    fs::write(
        home.join("session_index.jsonl"),
        line(K1, "/work/one") + "not json\n" + &line("../../etc", "/bad") + &line(K2, "/work/two"),
    )
    .unwrap();
    fs::write(home.join(format!("locks/sessions/{K1}.lock")), "").unwrap();
    home
}

fn all(tmp: &Path) -> Vec<Other> {
    let home = kimi_home(tmp);
    Kind::ALL.into_iter().map(|k| client(k, &home)).collect()
}

#[test]
fn every_row_says_it_is_watch_only_and_the_rest_say_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let text = show::others_list(
        Ok("claude rows\n".into()),
        &all(tmp.path()),
        &Redactor::new(),
    )
    .unwrap();
    assert!(text.starts_with("claude rows\n"), "{text}");
    for (name, id) in [("gemini", G), ("qwen", Q), ("kimi", K1), ("kimi", K2)] {
        let row = text
            .lines()
            .find(|l| l.contains(&id[..13]))
            .unwrap_or_else(|| panic!("{id}: {text}"));
        assert!(
            row.contains(&format!("watch only: {name} has no documented way in")),
            "{row}"
        );
    }
    for name in ["antigravity", "copilot", "cursor"] {
        let line = text
            .lines()
            .find(|l| l.starts_with(&format!("{name}: nothing")))
            .unwrap_or_else(|| panic!("{name}: {text}"));
        assert!(line.contains("no documented way in"), "{line}");
    }
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!text.contains("etc"), "{text}");
}

#[test]
fn a_claude_error_does_not_hide_the_other_clients() {
    let tmp = tempfile::tempdir().unwrap();
    let list = [client(Kind::Qwen, tmp.path())];
    let text = show::others_list(Err("no claude".into()), &list, &Redactor::new()).unwrap();
    assert!(
        text.contains("claude: no claude") && text.contains(&Q[..13]),
        "{text}"
    );
    let alone = show::others_list(Err("no claude".into()), &[], &Redactor::new());
    assert_eq!(alone, Err("no claude".into()));
}

#[test]
fn kimi_lists_a_locked_session_first() {
    let tmp = tempfile::tempdir().unwrap();
    let list = client(Kind::Kimi, &kimi_home(tmp.path()))
        .discover()
        .unwrap()
        .unwrap();
    let rows: Vec<_> = list
        .iter()
        .map(|s| (s.session_id.as_str(), s.state.as_str(), s.cwd.as_str()))
        .collect();
    assert_eq!(
        rows,
        [(K1, "locked", "/work/one"), (K2, "unknown", "/work/two")]
    );
}

#[test]
fn a_linked_kimi_index_is_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let home = kimi_home(tmp.path());
    let index = home.join("session_index.jsonl");
    fs::rename(&index, tmp.path().join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("elsewhere"), &index).unwrap();
    assert!(client(Kind::Kimi, &home).discover().unwrap().is_err());
}

#[test]
fn output_gemini_does_not_document_is_an_error_not_a_guess() {
    fn odd(_: &str, _: &[&str]) -> Result<Vec<u8>, String> {
        Ok(b"Please sign in\n".to_vec())
    }
    let c = Other {
        kind: Kind::Gemini,
        home: "/nonexistent".into(),
        run: odd,
    };
    assert!(c.discover().unwrap().is_err());
}

#[test]
fn no_other_client_can_be_sent_to() {
    let tmp = tempfile::tempdir().unwrap();
    for c in all(tmp.path()) {
        let list = c.discover().and_then(Result::ok).unwrap_or_default();
        let any = list
            .first()
            .cloned()
            .unwrap_or(busfactory_tap::agents::Session {
                session_id: G.into(),
                job_id: None,
                name: String::new(),
                cwd: String::new(),
                kind: "saved".into(),
                started_ms: None,
                state: "unknown".into(),
                pid: None,
                version: None,
                socket: None,
            });
        let sent = c.send(
            &env(tmp.path()),
            &any,
            "hi",
            &Redactor::new(),
            0,
            &mut |_| panic!("asked"),
        );
        assert!(sent.is_none(), "{}", c.name());
    }
}

#[test]
fn gemini_hooks_get_a_timeout_in_milliseconds_and_come_out_again() {
    let tmp = tempfile::tempdir().unwrap();
    let o = client(Kind::Gemini, tmp.path()).observe().unwrap();
    assert_eq!(o.hooks_file, tmp.path().join("settings.json"));
    let before = "{\n  \"theme\": \"dark\"\n}\n";
    fs::write(&o.hooks_file, before).unwrap();
    let cmd = "/s/busfactory-tap-hook.sh";
    hooks::apply(&o.hooks_file, Some(cmd), o.events, &mut |_| true).unwrap();
    let v: Value = serde_json::from_str(&fs::read_to_string(&o.hooks_file).unwrap()).unwrap();
    for ev in ["SessionStart", "BeforeTool", "AfterTool"] {
        assert_eq!(v["hooks"][ev][0]["hooks"][0]["command"], cmd, "{ev}");
        assert_eq!(v["hooks"][ev][0]["hooks"][0]["timeout"], 5000, "{ev}");
    }
    hooks::apply(&o.hooks_file, None, o.events, &mut |_| true).unwrap();
    assert_eq!(fs::read_to_string(&o.hooks_file).unwrap(), before);
}

#[test]
fn kimi_hooks_are_one_block_that_comes_out_byte_for_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let o = client(Kind::Kimi, tmp.path()).observe().unwrap();
    assert_eq!(o.hooks_file, tmp.path().join("config.toml"));
    let before =
        "# mine\ndefault_model = \"k2\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"true\"\n";
    fs::write(&o.hooks_file, before).unwrap();
    let cmd = "'/s p/busfactory-tap-hook.sh'";
    let mut seen = String::new();
    hooks::apply(&o.hooks_file, Some(cmd), o.events, &mut |d| {
        seen = d.to_owned();
        true
    })
    .unwrap();
    let after = fs::read_to_string(&o.hooks_file).unwrap();
    assert!(after.starts_with(before), "{after}");
    assert_eq!(after.matches("[[hooks]]").count(), 1 + o.events.len());
    assert!(!after.contains("PermissionRequest"), "{after}");
    assert!(seen.contains("+ [[hooks]]"), "{seen}");
    assert_eq!(
        hooks::apply(&o.hooks_file, Some(cmd), o.events, &mut |_| true).unwrap(),
        hooks::Outcome::Unchanged
    );
    hooks::apply(&o.hooks_file, None, o.events, &mut |_| true).unwrap();
    assert_eq!(fs::read_to_string(&o.hooks_file).unwrap(), before);
}

#[test]
fn a_kimi_config_with_inline_hooks_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    fs::write(&file, "hooks = []\n").unwrap();
    let r = hooks::apply(&file, Some("x"), hooks::EVENTS, &mut |_| panic!("asked"));
    assert!(r.is_err(), "{r:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "hooks = []\n");
}

#[test]
fn gemini_tool_events_are_recorded_and_shown_without_their_input() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(tmp.path());
    let root = e.state.join("taps").join("gemini");
    let mut t = tap::Tap::open(&root, G, &Redactor::new()).unwrap();
    let ev = |name: &str, ts: &str| {
        serde_json::to_vec(
            &json!({"session_id": G, "cwd": "/w", "hook_event_name": name,
            "timestamp": ts, "tool_name": "run_shell_command",
            "tool_input": {"command": "SECRET"}, "tool_response": {}}),
        )
        .unwrap()
    };
    t.ingest(
        &serde_json::to_vec(&json!({"session_id": G, "hook_event_name": "SessionStart"})).unwrap(),
        SystemTime::now(),
    )
    .unwrap();
    for (name, ts) in [
        ("BeforeTool", "1"),
        ("AfterTool", "2"),
        ("BeforeTool", "3"),
        ("AfterTool", "4"),
    ] {
        assert!(
            t.ingest(&ev(name, ts), SystemTime::now()).unwrap() > 0,
            "{name} {ts}"
        );
    }
    let events = fs::read_to_string(root.join(G).join("events.jsonl")).unwrap();
    assert!(!events.contains("SECRET"), "{events}");
    assert!(events.contains("busfactory.tap.gemini"), "{events}");
    let text =
        show::other_tap(&e, &[client(Kind::Gemini, tmp.path())], &Redactor::new(), G).unwrap();
    assert!(text.matches("run_shell_command").count() >= 2, "{text}");
    assert!(
        text.contains("watch only: gemini has no documented way in"),
        "{text}"
    );
    assert!(text.contains("paired"), "{text}");
}

#[test]
fn a_session_nobody_lists_is_not_theirs() {
    let tmp = tempfile::tempdir().unwrap();
    let list = [client(Kind::Qwen, tmp.path())];
    assert!(show::other_tap(&env(tmp.path()), &list, &Redactor::new(), "zzzz").is_none());
    let text = show::other_tap(&env(tmp.path()), &list, &Redactor::new(), &Q[..8]).unwrap();
    assert!(
        text.contains("hooks: unavailable (busfactory knows no documented hooks for qwen)"),
        "{text}"
    );
}
