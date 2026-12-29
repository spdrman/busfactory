mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};

const FAKE_CARGO: &str = r#"echo "cargo-out $*"
echo "cargo-err $*" >&2
case "$2" in
  fail) exit 7;;
  term) trap 'echo got-term > "$MARK"; exit 0' TERM; sleep 30 & wait;;
  nested) cargo test inner;;
esac
"#;

struct Setup {
    rig: Rig,
    real: PathBuf,
    shims: PathBuf,
    rc: PathBuf,
    rc_missing: PathBuf,
    settings: PathBuf,
}

fn setup() -> Setup {
    let mut rig = Rig::new();
    let real = rig.dir("real");
    script(&real, "cargo", FAKE_CARGO);
    script(&real, "pnpm", "echo \"pnpm-out $*\"\n");
    script(&real, "pytest", "echo \"pytest-out $*\"\nexit 1\n");
    let home = rig.dir("home");
    let rc = home.join(".zshrc");
    fs::write(&rc, "export FOO=1\nalias ll='ls -l'\n").unwrap();
    let rc_missing = home.join(".bashrc");
    let settings = home.join(".claude/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        r#"{"permissions":{"allow":["Bash(ls:*)"]},"model":"x"}"#,
    )
    .unwrap();
    rig.path = format!("{}:{}", real.display(), SYSTEM_PATH);
    let shims = rig.dir("shims");
    Setup {
        rig,
        real,
        shims,
        rc,
        rc_missing,
        settings,
    }
}

impl Setup {
    fn install_args(&self) -> Vec<String> {
        [
            "route",
            "install",
            "--shim-dir",
            self.shims.to_str().unwrap(),
            "--shell-rc",
            self.rc.to_str().unwrap(),
            "--shell-rc",
            self.rc_missing.to_str().unwrap(),
            "--claude-settings",
            self.settings.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    fn install(&self) -> std::process::Output {
        let args = self.install_args();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.rig.run(&refs)
    }

    fn hashes(&self) -> Vec<String> {
        [&self.rc, &self.rc_missing, &self.settings]
            .iter()
            .map(|p| sha256_of(p))
            .collect()
    }

    fn with_shims(&mut self) {
        self.rig.path = format!(
            "{}:{}:{}",
            self.shims.display(),
            self.real.display(),
            SYSTEM_PATH
        );
    }

    fn tool(&self, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.shims.join(name));
        command.args(args).stdin(Stdio::null());
        self.rig.environ(&mut command);
        command
    }

    fn direct(&self, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.real.join(name));
        command.args(args).stdin(Stdio::null());
        self.rig.environ(&mut command);
        command.env("PATH", format!("{}:{}", self.real.display(), SYSTEM_PATH));
        command
    }
}

#[test]
fn install_then_uninstall_restores_every_file_byte_for_byte_865() {
    let s = setup();
    let before = s.hashes();
    assert_eq!(before[1], "absent");
    let out = s.install();
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    for name in ["cargo", "pnpm", "pytest", "npm"] {
        let shim = s.shims.join(name);
        let text = fs::read_to_string(&shim).unwrap();
        assert!(text.starts_with("#!/bin/sh\n"), "{text}");
        assert!(
            text.contains(&format!("route shim {name} -- \"$@\"")),
            "{text}"
        );
        assert_eq!(
            fs::metadata(&shim).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    let rc = fs::read_to_string(&s.rc).unwrap();
    assert!(rc.starts_with("export FOO=1\nalias ll='ls -l'\n"));
    assert!(rc.contains("# >>> rigyard route >>>"), "{rc}");
    assert!(
        rc.contains(&format!("export PATH='{}':\"$PATH\"", s.shims.display())),
        "{rc}"
    );
    assert!(fs::read_to_string(&s.rc_missing)
        .unwrap()
        .contains("# <<< rigyard route <<<"));
    let settings: Value = serde_json::from_str(&fs::read_to_string(&s.settings).unwrap()).unwrap();
    assert_eq!(settings["permissions"]["allow"], json!(["Bash(ls:*)"]));
    assert_eq!(settings["model"], "x");
    let hook = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "Bash");
    assert!(hook["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("route hook"));
    assert_ne!(s.hashes(), before);
    println!(
        "HASHES before {before:?}\nHASHES installed {:?}",
        s.hashes()
    );
    let status = s.rig.json(&["route", "status"]);
    assert_eq!(status["installed"], true);
    assert!(
        status["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["state"] == "as installed"),
        "{status}"
    );

    let back = s.rig.run(&["route", "uninstall"]);
    assert_eq!(code_of(&back), 0, "{}", dump(&back));
    assert_eq!(s.hashes(), before);
    println!("HASHES restored {:?}", s.hashes());
    assert!(!s.shims.exists());
    assert_eq!(s.rig.json(&["route", "status"])["installed"], false);
}

#[test]
fn a_second_install_is_refused_and_names_the_way_out_865() {
    let s = setup();
    assert_eq!(code_of(&s.install()), 0);
    let after_first = s.hashes();
    let again = s.install();
    assert_eq!(code_of(&again), 229, "{}", dump(&again));
    assert!(String::from_utf8_lossy(&again.stderr).contains("route uninstall"));
    assert_eq!(s.hashes(), after_first);
}

#[test]
fn nothing_reaches_agent_settings_or_the_shell_unless_the_command_names_the_file_865() {
    let s = setup();
    let before = s.hashes();
    let out = s
        .rig
        .run(&["route", "install", "--shim-dir", s.shims.to_str().unwrap()]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert_eq!(s.hashes(), before);
    assert!(s.shims.join("cargo").is_file());
    assert_eq!(code_of(&s.rig.run(&["route", "uninstall"])), 0);
    assert!(!s.shims.exists());
    let no_dir = s.rig.run(&["route", "install"]);
    assert_eq!(code_of(&no_dir), 220, "{}", dump(&no_dir));
}

#[test]
fn a_shell_file_edited_after_install_loses_only_the_block_865() {
    let s = setup();
    let before = s.hashes();
    s.install();
    let mut text = fs::read_to_string(&s.rc).unwrap();
    text.push_str("export LATER=1\n");
    fs::write(&s.rc, &text).unwrap();
    let out = s.rig.run(&["route", "uninstall"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("changed since install"));
    assert_eq!(
        fs::read_to_string(&s.rc).unwrap(),
        "export FOO=1\nalias ll='ls -l'\nexport LATER=1\n"
    );
    assert_eq!(s.hashes()[2], before[2]);
    assert!(!s.rc_missing.exists());
}

#[test]
fn an_agent_settings_file_edited_after_install_is_left_alone_and_reported_865() {
    let s = setup();
    s.install();
    let edited = r#"{"edited":true}"#;
    fs::write(&s.settings, edited).unwrap();
    let out = s.rig.run(&["route", "uninstall"]);
    assert_eq!(code_of(&out), 229, "{}", dump(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("settings.json"));
    assert_eq!(fs::read_to_string(&s.settings).unwrap(), edited);
    let status = s.rig.json(&["route", "status"]);
    assert_eq!(status["installed"], true);
    assert_eq!(status["files"].as_array().unwrap().len(), 1);
    assert_eq!(status["files"][0]["state"], "changed");
    assert!(!s.rc_missing.exists());
}

#[test]
fn uninstall_with_nothing_installed_says_so_and_changes_nothing_865() {
    let s = setup();
    let before = s.hashes();
    let out = s.rig.run(&["route", "uninstall"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing is installed"));
    assert_eq!(s.hashes(), before);
}

#[test]
fn the_rc_block_puts_the_shims_first_on_path_865() {
    let s = setup();
    s.install();
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!(". {} && command -v cargo", s.rc.display()))
        .env_clear()
        .env("PATH", &s.rig.path)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        s.shims.join("cargo").display().to_string()
    );
}

#[test]
fn routed_commands_pass_output_and_exit_codes_through_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    let cases: [(&str, &[&str]); 6] = [
        ("cargo", &["test", "a", "b"]),
        ("cargo", &["test", "fail"]),
        ("cargo", &["build", "--release"]),
        ("cargo", &["+nightly", "test", "x"]),
        ("pnpm", &["build"]),
        ("pytest", &["-q", "tests"]),
    ];
    for (name, args) in cases {
        let direct = s.direct(name, args).output().unwrap();
        let wrapped = s.tool(name, args).output().unwrap();
        assert_eq!(
            wrapped.stdout,
            direct.stdout,
            "{name} {args:?}: {}",
            dump(&wrapped)
        );
        assert_eq!(
            wrapped.stderr,
            direct.stderr,
            "{name} {args:?}: {}",
            dump(&wrapped)
        );
        assert_eq!(code_of(&wrapped), code_of(&direct), "{name} {args:?}");
    }
    let jobs = s.rig.json(&["list"]);
    assert_eq!(jobs.as_array().unwrap().len(), 6, "{jobs}");
    assert!(jobs
        .as_array()
        .unwrap()
        .iter()
        .all(|j| j["client"] == "shim"));
    let states: Vec<&str> = jobs
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .map(|j| j["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        [
            "succeeded",
            "command_failed",
            "succeeded",
            "succeeded",
            "succeeded",
            "command_failed"
        ]
    );
}

#[test]
fn commands_that_are_not_a_build_or_a_test_run_directly_and_leave_no_job_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    for args in [
        vec!["fmt", "--check"],
        vec!["--version"],
        vec![],
        vec!["run", "--", "x"],
    ] {
        let direct = s.direct("cargo", &args).output().unwrap();
        let wrapped = s.tool("cargo", &args).output().unwrap();
        assert_eq!(wrapped.stdout, direct.stdout, "{args:?}");
        assert_eq!(wrapped.stderr, direct.stderr, "{args:?}");
        assert_eq!(code_of(&wrapped), code_of(&direct), "{args:?}");
    }
    assert_eq!(s.rig.json(&["list"]), json!([]));
}

#[test]
fn the_bypass_variable_runs_the_command_directly_and_touches_no_state_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    let direct = s.direct("cargo", &["test", "a"]).output().unwrap();
    let bypassed = s
        .tool("cargo", &["test", "a"])
        .env("RIGYARD_BYPASS", "1")
        .output()
        .unwrap();
    assert_eq!(bypassed.stdout, direct.stdout);
    assert_eq!(bypassed.stderr, direct.stderr);
    assert_eq!(code_of(&bypassed), 0);
    assert!(!s.rig.dir("state").join("journal.sqlite").exists());
    let broken = s
        .tool("cargo", &["test", "fail"])
        .env("RIGYARD_BYPASS", "1")
        .output()
        .unwrap();
    assert_eq!(code_of(&broken), 7);
}

#[test]
fn a_command_inside_an_allocation_runs_its_nested_commands_directly_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    s.rig.slots(1);
    let out = s.tool("cargo", &["test", "nested"]).output().unwrap();
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("cargo-out test nested"), "{stdout}");
    assert!(stdout.contains("cargo-out test inner"), "{stdout}");
    assert_eq!(s.rig.json(&["list"]).as_array().unwrap().len(), 1);
}

#[test]
fn a_routed_command_waits_for_a_slot_and_says_why_on_stderr_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    s.rig.slots(1);
    let held = s.rig.submit(&[], &["sleep", "30"]);
    s.rig.until(&held, "running");
    let waiting = s
        .tool("cargo", &["test", "waited"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let jobs = s.rig.json(&["list"]);
        if jobs
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["state"] == "queued" && j["reason_code"] == "slots_full")
        {
            break;
        }
        assert!(Instant::now() < end, "never queued");
        sleep(Duration::from_millis(25));
    }
    s.rig.ok(&["cancel", &held]);
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("waiting for a slot, 1 of 1 in use"),
        "{stderr}"
    );
    assert!(stderr.contains("cargo-err test waited"), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "cargo-out test waited\n"
    );
}

#[test]
fn a_signal_to_the_wrapper_reaches_the_command_and_the_exit_code_says_which_865() {
    let mut s = setup();
    s.install();
    s.with_shims();
    let mark = s.rig.dir("mark");
    let child = s
        .tool("cargo", &["test", "term"])
        .env("MARK", &mark)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if s.rig
            .json(&["list"])
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["state"] == "running")
        {
            break;
        }
        assert!(Instant::now() < end, "never running");
        sleep(Duration::from_millis(25));
    }
    sleep(Duration::from_millis(300));
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let out = child.wait_with_output().unwrap();
    assert_eq!(code_of(&out), 143);
    assert_eq!(fs::read_to_string(&mark).unwrap(), "got-term\n");
    let jobs = s.rig.json(&["list"]);
    assert_eq!(jobs[0]["state"], "command_failed");
    assert_eq!(jobs[0]["signal"], 15);
}

#[test]
fn a_competing_offrig_shim_stops_the_install_and_doctor_names_it_865() {
    let s = setup();
    script(
        &s.real,
        "cargo",
        "exec offrig run --rig box -- cargo \"$@\"\n",
    );
    let before = s.hashes();
    let out = s.install();
    assert_eq!(code_of(&out), 229, "{}", dump(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("offrig") && stderr.contains("cargo"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&s.real.join("cargo").display().to_string()),
        "{stderr}"
    );
    assert_eq!(s.hashes(), before);
    assert!(!s.shims.exists());
    let doctor = s.rig.json_any(&["doctor"]);
    let check = doctor
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "competing_wrappers")
        .unwrap();
    assert_eq!(check["level"], "fail", "{doctor}");
    assert!(check["detail"].as_str().unwrap().contains("offrig"));
}

#[test]
fn the_agent_hook_rewrites_a_plain_build_or_test_and_leaves_everything_else_alone_865() {
    let s = setup();
    let ask = |command: &str, tool: &str| {
        let input = json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"command": command}}).to_string();
        let out = s.rig.run_with_stdin(&["route", "hook"], &input);
        assert_eq!(code_of(&out), 0, "{}", dump(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let rewritten: Value =
        serde_json::from_str(&ask("cargo test -p busfactory-core", "Bash")).unwrap();
    let output = &rewritten["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "PreToolUse");
    assert_eq!(output["permissionDecision"], "ask");
    let command = output["updatedInput"]["command"].as_str().unwrap();
    assert!(command.starts_with('\''), "{command}");
    assert!(
        command.contains("' run --client claude-code -- cargo test -p busfactory-core"),
        "{command}"
    );
    for plain in [
        "cargo build",
        "pnpm test",
        "pytest -q",
        "cargo +nightly test",
    ] {
        assert!(ask(plain, "Bash").contains("updatedInput"), "{plain}");
    }
    for left_alone in [
        "ls -l",
        "cargo fmt",
        "cargo test | tail",
        "cargo test && echo done",
        "cd x; cargo test",
        "cargo test $(echo a)",
        "FOO=1 cargo test",
        "/usr/bin/cargo test",
    ] {
        assert_eq!(ask(left_alone, "Bash"), "", "{left_alone}");
    }
    assert_eq!(ask("cargo test", "Read"), "");
    let junk = s.rig.run_with_stdin(&["route", "hook"], "not json");
    assert_eq!(code_of(&junk), 0);
    assert!(junk.stdout.is_empty());
    let mut bypass = s.rig.command(&["route", "hook"]);
    let mut child = bypass
        .env("RIGYARD_BYPASS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#)
        .unwrap();
    assert!(child.wait_with_output().unwrap().stdout.is_empty());
}

#[test]
fn doctor_checks_the_installed_routing_and_notices_a_changed_shim_865() {
    let s = setup();
    s.install();
    let ok = s.rig.json_any(&["doctor"]);
    let route = ok
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "route")
        .unwrap();
    assert_eq!(route["level"], "ok", "{ok}");
    fs::write(s.shims.join("cargo"), "#!/bin/sh\necho changed\n").unwrap();
    let out = s.rig.run(&["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(code_of(&out), 231, "{}", dump(&out));
    assert!(text.contains("changed"), "{text}");
}
