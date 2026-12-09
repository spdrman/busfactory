//! #355 (phase 1 of #348): `busfactory sessions`. A stand-in `claude` on PATH prints the synthetic
//! `agents.json` and records its arguments, so a test sees the one call busfactory makes and never
//! needs the real CLI. Every settings file here is in a throwaway directory.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use common::*;

const S: &str = "22222222-2222-4222-8222-222222222222";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code/tap-355")
        .join(name)
}

/// A `bin/claude` that answers `agents --json` and logs every call.
fn fake_claude(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = dir.join("claude-calls.log");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1 $2\" = 'agents --json' ]; then cat '{}'; exit 0; fi\nexit 99\n",
        log.display(),
        fixture("agents.json").display()
    );
    let p = bin.join("claude");
    fs::write(&p, script).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn sessions(home: &Path, args: &[&str]) -> Output {
    let bin = fake_claude(home);
    let mut c = command(home);
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("CLAUDE_CONFIG_DIR", home.join("cfg"))
        .env("BUSFACTORY_CONFIG", home.join("none.toml"));
    c.arg("sessions").args(args);
    c.output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn sessions_lists_what_claude_agents_json_printed_and_calls_nothing_else() {
    let home = busfactory_testkit::xdg_temp();
    let o = sessions(home.path(), &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let text = out(&o);
    assert!(
        text.contains("refactor parser") && text.contains("watch"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'));
    let calls = fs::read_to_string(home.path().join("claude-calls.log")).unwrap();
    assert_eq!(
        calls.trim(),
        "agents --json",
        "the one call busfactory makes"
    );
}

#[test]
fn sessions_without_the_cli_says_so_and_fails() {
    let home = busfactory_testkit::xdg_temp();
    let mut c = command(home.path());
    c.env("PATH", "")
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let o = c.args(["sessions"]).output().unwrap();
    assert!(!o.status.success());
    assert!(stderr(&o).contains("claude"), "{}", stderr(&o));
}

#[test]
fn tap_of_a_session_nobody_posted_for_says_unavailable_and_how_to_turn_it_on() {
    let home = busfactory_testkit::xdg_temp();
    let o = sessions(home.path(), &["tap", "refactor parser"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let text = out(&o);
    assert!(
        text.contains("unavailable") && text.contains("hooks install"),
        "{text}"
    );
    assert!(text.contains("watch only"), "{text}");
}

#[test]
fn hooks_install_prints_the_diff_and_without_a_yes_writes_nothing() {
    let home = busfactory_testkit::xdg_temp();
    let cfg = home.path().join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    fs::copy(fixture("settings-before.json"), cfg.join("settings.json")).unwrap();
    let mut c = command(home.path());
    c.env("XDG_STATE_HOME", home.path().join("state"))
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"))
        .stdin(Stdio::piped());
    let mut child = c
        .args([
            "sessions",
            "hooks",
            "install",
            "--client",
            "claude",
            "--config-dir",
        ])
        .arg(&cfg)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    }
    let o = child.wait_with_output().unwrap();
    let text = out(&o);
    assert!(
        text.contains("busfactory-tap-hook.sh") && text.contains("+"),
        "the diff is shown: {text}"
    );
    let token = endpoint_token(home.path());
    assert!(
        !text.contains(&token),
        "the diff never prints the token: {text}"
    );
    assert_eq!(
        fs::read(cfg.join("settings.json")).unwrap(),
        fs::read(fixture("settings-before.json")).unwrap()
    );
}

#[test]
fn hooks_install_yes_then_uninstall_yes_round_trips_and_keeps_the_token_out_of_the_output_of_list()
{
    let home = busfactory_testkit::xdg_temp();
    let cfg = home.path().join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    fs::copy(fixture("settings-before.json"), cfg.join("settings.json")).unwrap();
    let run = |args: &[&str]| {
        let mut c = command(home.path());
        c.env("XDG_STATE_HOME", home.path().join("state"))
            .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
        c.args(["sessions", "hooks"])
            .args(args)
            .arg("--client")
            .arg("claude");
        c.arg("--config-dir").arg(&cfg).arg("--yes");
        c.output().unwrap()
    };
    let o = run(&["install"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let now = fs::read_to_string(cfg.join("settings.json")).unwrap();
    assert!(
        now.contains("\"type\": \"command\"") && now.contains("busfactory-tap-hook.sh"),
        "{now}"
    );
    let token = endpoint_token(home.path());
    assert!(
        !now.contains(&token) && !out(&o).contains(&token),
        "no token in settings or output"
    );
    assert!(home
        .path()
        .join("state/busfactory/tap/busfactory-tap-hook.sh")
        .is_file());
    let o = run(&["uninstall"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        fs::read(cfg.join("settings.json")).unwrap(),
        fs::read(fixture("settings-before.json")).unwrap()
    );
    assert_ne!(
        endpoint_token(home.path()),
        token,
        "uninstall rotates the token"
    );
}

#[test]
fn hooks_install_refuses_a_client_it_has_no_hooks_for() {
    let home = busfactory_testkit::xdg_temp();
    let o = busfactory(
        home.path(),
        &[
            "sessions", "hooks", "install", "--client", "cursor", "--yes",
        ],
    );
    assert!(!o.status.success());
    assert!(stderr(&o).contains("claude"), "{}", stderr(&o));
}

#[test]
fn codex_hooks_go_into_hooks_json_and_come_out_again() {
    let home = busfactory_testkit::xdg_temp();
    let codex = home.path().join("codex");
    fs::create_dir_all(&codex).unwrap();
    let dir = codex.to_str().unwrap();
    let run = |verb: &str| {
        let o = sessions(
            home.path(),
            &[
                "hooks",
                verb,
                "--client",
                "codex",
                "--config-dir",
                dir,
                "--yes",
            ],
        );
        assert!(o.status.success(), "{}", stderr(&o));
        out(&o)
    };
    let said = run("install");
    assert!(said.contains("/hooks"), "{said}");
    let file = fs::read_to_string(codex.join("hooks.json")).unwrap();
    assert!(
        file.contains("PreToolUse") && file.contains("busfactory-tap-hook.sh"),
        "{file}"
    );
    assert!(!file.contains("PostToolUseFailure") && !file.contains("PermissionRequest"));
    run("uninstall");
    let file = fs::read_to_string(codex.join("hooks.json")).unwrap();
    assert!(!file.contains("busfactory-tap-hook.sh"), "{file}");
}

/// #348: the other clients, through the binary. A stand-in `qwen` prints one synthetic row.
#[test]
fn another_client_is_listed_watch_only_and_refuses_a_send() {
    const Q: &str = "bbbbbbbb-2222-4222-8222-222222222222";
    let home = busfactory_testkit::xdg_temp();
    let bin = fake_claude(home.path());
    let qwen = bin.join("qwen");
    fs::write(
        &qwen,
        format!("#!/bin/sh\necho '{{\"sessionId\":\"{Q}\",\"cwd\":\"/w\"}}'\n"),
    )
    .unwrap();
    fs::set_permissions(&qwen, fs::Permissions::from_mode(0o755)).unwrap();
    let o = sessions(home.path(), &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let text = out(&o);
    assert!(
        text.contains("refactor parser")
            && text.contains("watch only: qwen has no documented way in"),
        "{text}"
    );
    let o = sessions(home.path(), &["send", Q, "hello"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("watch only: qwen has no documented way in"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn kimi_hooks_go_into_config_toml_and_come_out_again() {
    let home = busfactory_testkit::xdg_temp();
    let kimi = home.path().join("kimi");
    fs::create_dir_all(&kimi).unwrap();
    let dir = kimi.to_str().unwrap();
    let run = |verb: &str| {
        sessions(
            home.path(),
            &[
                "hooks",
                verb,
                "--client",
                "kimi",
                "--config-dir",
                dir,
                "--yes",
            ],
        )
    };
    let o = run("install");
    assert!(o.status.success(), "{}", stderr(&o));
    let file = fs::read_to_string(kimi.join("config.toml")).unwrap();
    assert!(
        file.contains("[[hooks]]") && file.contains("busfactory-tap-hook.sh"),
        "{file}"
    );
    let o = run("uninstall");
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(fs::read_to_string(kimi.join("config.toml")).unwrap(), "");
}

#[test]
fn allow_transcripts_is_a_per_client_switch_that_starts_off() {
    let home = busfactory_testkit::xdg_temp();
    let o = sessions(home.path(), &["tap", "refactor parser"]);
    assert!(out(&o).contains("transcripts: off"), "{}", out(&o));
    let o = sessions(home.path(), &["allow-transcripts", "claude"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = sessions(home.path(), &["tap", "refactor parser"]);
    assert!(!out(&o).contains("transcripts: off"), "{}", out(&o));
    let o = sessions(home.path(), &["allow-transcripts", "claude", "--revoke"]);
    assert!(o.status.success());
    let o = sessions(home.path(), &["tap", "refactor parser"]);
    assert!(out(&o).contains("transcripts: off"));
    let o = sessions(home.path(), &["allow-transcripts", "codex"]);
    assert!(!o.status.success());
}

fn endpoint_token(home: &Path) -> String {
    let v: serde_json::Value =
        serde_json::from_slice(&fs::read(home.join("state/busfactory/tap/endpoint.json")).unwrap())
            .unwrap();
    v["token"].as_str().unwrap().to_owned()
}

/// The socket `--follow` listens on, where busfactory puts it for this state directory.
fn sock_path(home: &Path) -> PathBuf {
    busfactory_tap::hooks::socket_path(
        &home.join("state/busfactory"),
        &busfactory_tap::hooks::default_short(),
    )
    .unwrap()
}

fn post(sock: &Path, host: &str, auth: &str, body: &[u8]) -> String {
    use std::io::{Read, Write};
    let mut s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    let head = format!(
        "POST /busfactory-tap/hook HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    r.lines().next().unwrap_or("").to_owned()
}

#[test]
fn follow_takes_hook_posts_with_the_token_only_and_records_the_tapped_session() {
    use std::io::{BufRead, BufReader};
    let home = busfactory_testkit::xdg_temp();
    let bin = fake_claude(home.path());
    let mut c = command(home.path());
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", home.path().join("cfg"))
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let mut child = c
        .args(["sessions", "tap", "refactor parser", "--follow"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    assert!(
        first.contains("listening on") && first.contains("hook.sock"),
        "{first}"
    );
    let ep: serde_json::Value = serde_json::from_slice(
        &fs::read(home.path().join("state/busfactory/tap/endpoint.json")).unwrap(),
    )
    .unwrap();
    let sock = sock_path(home.path());
    {
        use std::os::unix::fs::PermissionsExt;
        let m = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(m(&sock), 0o600, "the socket is the user's alone");
        assert_eq!(m(sock.parent().unwrap()), 0o700);
    }
    let token = ep["token"].as_str().unwrap();
    let hooks = fs::read_to_string(fixture("hooks.jsonl")).unwrap();
    let line = hooks.lines().nth(2).unwrap().as_bytes();
    let h = "localhost".to_owned();
    assert!(post(&sock, &h, "Bearer nope", line).contains("401"));
    assert!(post(&sock, "evil.example", &format!("Bearer {token}"), line).contains("404"));
    assert!(post(&sock, &h, &format!("Bearer {token}"), line).contains("200"));
    // Another session's event is answered and dropped.
    let other = br#"{"session_id":"33333333-3333-4333-8333-333333333333","hook_event_name":"SessionStart"}"#;
    assert!(post(&sock, &h, &format!("Bearer {token}"), other).contains("200"));
    child.kill().unwrap();
    child.wait().unwrap();
    let events = fs::read_to_string(
        home.path()
            .join(format!("state/busfactory/taps/claude/{S}/events.jsonl")),
    )
    .unwrap();
    assert!(
        events.contains("tool_started") && !events.contains("SYNTHETIC-SECRET-PATH"),
        "{events}"
    );
    assert!(!home
        .path()
        .join("state/busfactory/taps/claude/33333333-3333-4333-8333-333333333333")
        .exists());
}

#[test]
fn a_slow_client_does_not_hold_the_receiver() {
    use std::io::{BufRead, BufReader, Read, Write};
    let home = busfactory_testkit::xdg_temp();
    let bin = fake_claude(home.path());
    let mut c = command(home.path());
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", home.path().join("cfg"))
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let mut child = c
        .args(["sessions", "tap", "refactor parser", "--follow"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let ep: serde_json::Value = serde_json::from_slice(
        &fs::read(home.path().join("state/busfactory/tap/endpoint.json")).unwrap(),
    )
    .unwrap();
    let sock = sock_path(home.path());
    let token = ep["token"].as_str().unwrap().to_owned();
    // Forty clients that connect and say nothing, then half a request line.
    let mut slow: Vec<std::os::unix::net::UnixStream> = (0..40)
        .map(|_| std::os::unix::net::UnixStream::connect(&sock).unwrap())
        .collect();
    for s in slow.iter_mut().take(10) {
        s.write_all(b"POST /busfactory-tap/hook HTTP/1.1\r\nHost: ")
            .unwrap();
    }
    // They are cut off by the header timeout, and a real post then goes through.
    let t = std::time::Instant::now();
    for s in &mut slow {
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(8)));
        let mut b = [0u8; 16];
        let _ = s.read(&mut b);
    }
    assert!(
        t.elapsed() < std::time::Duration::from_secs(6),
        "{:?}",
        t.elapsed()
    );
    let hooks = fs::read_to_string(fixture("hooks.jsonl")).unwrap();
    let h = "localhost".to_owned();
    assert!(post(
        &sock,
        &h,
        &format!("Bearer {token}"),
        hooks.lines().nth(2).unwrap().as_bytes()
    )
    .contains("200"));
    child.kill().unwrap();
    child.wait().unwrap();
}

/// #373: no tty means no send, and no `--yes` exists to get around it.
#[test]
fn sessions_send_without_a_terminal_sends_nothing() {
    let home = busfactory_testkit::xdg_temp();
    let o = sessions(home.path(), &["send", S, "stop and re-read the plan"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("no tty means no send"),
        "{}",
        stderr(&o)
    );
    assert!(!home
        .path()
        .join("state")
        .join("busfactory/taps/control")
        .exists());
    let o = sessions(home.path(), &["send", S, "x", "--yes"]);
    assert!(!o.status.success());
}
