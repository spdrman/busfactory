//! #427 from the command line: `workflow run` goes through the scheduler and its journal, an
//! approval stops it until `workflow resume --approve`, and a vendor CLI step runs through its
//! installed extension. The model is the scripted fake and the vendor CLI is a stand-in that
//! prints a recorded Codex stream; nothing here starts a real CLI.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, ndjson, stderr};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn workflow(home: &Path, name: &str, text: &str) {
    let dir = home.join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

/// Every file under `dir`.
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

fn named(home: &Path, name: &str) -> Vec<PathBuf> {
    walk(home)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n == name))
        .filter(|p| p.to_string_lossy().contains("workflow-runs"))
        .collect()
}

/// `workflow <args>` with a fake model that answers `texts` in the order runs ask.
fn scripted(home: &Path, texts: &[&str], path: Option<&Path>, args: &[&str]) -> Output {
    let script: Vec<String> = texts
        .iter()
        .map(|t| format!("Text({t:?}), Stop(EndTurn)"))
        .collect();
    let file = home.join("s.ron");
    fs::write(&file, format!("[{}]", script.join(", "))).unwrap();
    let mut c = command(home);
    c.args(["--json", "workflow"])
        .args(args)
        .arg("--script")
        .arg(&file);
    if let Some(bin) = path {
        c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    }
    c.output().unwrap()
}

fn agents(out: &Output) -> Vec<String> {
    ndjson(out)
        .iter()
        .filter(|l| l["type"] == "RunStarted")
        .map(|l| l["agent"].as_str().unwrap().to_owned())
        .collect()
}

const HELD: &str = r#"
[[step]]
id = "a"
agent = "explore"
prompt = "look at {{input}}"

[[step]]
id = "b"
agent = "general"
prompt = "build {{prev.summary}}"

[[route]]
from = "a"
to = "b"

[approvals]
required_for = ["shell"]
"#;

#[test]
fn an_approval_stops_workflow_run_and_resume_carries_it_on() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "held", HELD);
    let first = scripted(
        h,
        &["found it", "waiting"],
        None,
        &["run", "held", "the bug"],
    );
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    assert_eq!(agents(&first), ["lead", "explore"]);
    let journals = named(h, "plan.json");
    assert_eq!(journals.len(), 1, "{journals:?}");
    let dir = journals[0].parent().unwrap();
    let id = dir.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(
        fs::read_to_string(dir.join("out-a.txt")).unwrap(),
        "found it"
    );
    assert!(!dir.join("out-b.txt").exists());

    let done = scripted(
        h,
        &["built", "done"],
        None,
        &["resume", &id, "--approve", "b"],
    );
    assert_eq!(done.status.code(), Some(0), "{}", stderr(&done));
    assert_eq!(agents(&done), ["lead", "general"]);
    assert_eq!(fs::read_to_string(dir.join("out-b.txt")).unwrap(), "built");
}

#[test]
fn resume_of_a_run_that_does_not_exist_is_a_usage_error() {
    let home = xdg_temp();
    let out = busfactory(
        home.path(),
        &["workflow", "resume", "01900000-0000-7000-8000-000000000000"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

const VENDOR: &str = r#"
[[step]]
id = "review"
agent = "explore"
runtime = "cli.codex"
prompt = "review {{input}}"
"#;

const CODEX: &str = "org.devshell.busfactory.codex-cli";

/// A stand-in `codex` that answers `--version` and `--help` with what 0.167.0 printed and then
/// plays the recorded one-message turn.
fn stand_in(home: &Path) -> PathBuf {
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let cli = repo().join("fixtures/codex/cli-0.167.0");
    let stream = repo().join("examples/extensions/codex/fixtures/basic.jsonl");
    for (from, to) in [
        (cli.join("version.txt"), "version.txt"),
        (cli.join("help.txt"), "help.txt"),
        (stream, "stream.jsonl"),
    ] {
        fs::copy(from, bin.join(to)).unwrap();
    }
    let script = format!(
        "#!/bin/sh\nD='{}'\ncase \"$1\" in --version) cat \"$D/version.txt\"; exit 0;; --help) cat \"$D/help.txt\"; exit 0;; esac\ncat > \"$D/prompt.txt\"\ncat \"$D/stream.jsonl\"\n",
        bin.display()
    );
    let exe = bin.join("codex");
    fs::write(&exe, script).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn install_codex(home: &Path) {
    let registry = home.join("registry");
    let registry = registry.to_str().unwrap();
    let package = repo().join("examples/extensions/codex");
    for args in [["publish", package.to_str().unwrap()], ["install", CODEX]] {
        let out = busfactory(
            home,
            &["extensions", "--registry", registry, args[0], args[1]],
        );
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn a_vendor_step_runs_through_its_installed_extension() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "vendor", VENDOR);
    let bin = stand_in(h);
    install_codex(h);
    let out = scripted(h, &["thanks"], Some(&bin), &["run", "vendor", "the diff"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(bin.join("prompt.txt")).unwrap(),
        "review the diff"
    );
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let answers = named(h, "out-review.txt");
    assert_eq!(answers.len(), 1, "{said}");
    assert_eq!(fs::read_to_string(&answers[0]).unwrap(), "ok");
    // The attempt left a trace where `busfactory runs` looks.
    let listed = busfactory(h, &["--json", "runs", "list"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains(CODEX),
        "{}",
        String::from_utf8_lossy(&listed.stdout)
    );
}

#[test]
fn a_vendor_step_without_its_extension_fails_and_says_what_to_install() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "vendor", VENDOR);
    let bin = stand_in(h);
    let out = scripted(h, &["no"], Some(&bin), &["run", "vendor", "the diff"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // The run says whose project it is, so another project's screen does not follow it (#518).
    let project = h.join("proj").canonicalize().unwrap();
    for kept in named(h, "project.txt") {
        assert_eq!(fs::read_to_string(kept).unwrap(), project.to_string_lossy());
    }
    assert_eq!(named(h, "project.txt").len(), 1);
    // The reason is journaled with the step's outcome.
    let journal: String = walk(h)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter(|p| p.to_string_lossy().contains("workflow-runs"))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    assert!(
        journal.contains(&format!("busfactory extensions install {CODEX}")),
        "{journal}"
    );
    assert!(!bin.join("prompt.txt").exists(), "the CLI was not started");
}

/// What the desktop's Cancel sends (#312, #313): one SIGTERM to the process running the workflow.
#[test]
fn a_sigterm_during_a_vendor_step_is_journaled_as_cancelled() {
    let home = xdg_temp();
    let h = home.path();
    workflow(h, "vendor", VENDOR);
    let bin = stand_in(h);
    install_codex(h);
    // The same stand-in, but it stays busy once it has the prompt.
    let exe = bin.join("codex");
    let slow = fs::read_to_string(&exe)
        .unwrap()
        .replace("cat \"$D/stream.jsonl\"", "exec sleep 60");
    fs::write(&exe, slow).unwrap();
    let script = h.join("s.ron");
    fs::write(&script, "[Text(\"done\"), Stop(EndTurn)]").unwrap();
    let mut c = command(h);
    c.args(["workflow", "run", "vendor", "the diff", "--script"])
        .arg(&script)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let child = c.spawn().unwrap();
    let started = Instant::now();
    while !bin.join("prompt.txt").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the step never started"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let killed = Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(killed.success());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let journals = named(h, "plan.json");
    let dir = journals[0].parent().unwrap();
    let journal: String = walk(dir)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    assert!(journal.contains("\"op\":\"cancel\""), "{journal}");
}
