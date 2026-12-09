//! #312: what the app can start, with a stand-in `busfactory` that records its arguments.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use busfactory_bridge::controls::{ControlsDto, Dirs};
use busfactory_core::workflow::durable::{Input, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_desktop_lib::controls::{find_cli, Answer, Controls, MAX_TASK_BYTES};
use serde_json::{json, Value};

fn here(p: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).unwrap()
}

fn dirs(root: &Path) -> Dirs {
    let d = Dirs {
        extensions: root.join("data/extensions"),
        policy: root.join("config/extension-policy.toml"),
        config: root.join("config"),
        project: root.join("project"),
        runs: root.join("state/workflow-runs"),
        worktrees: root.join("cache/worktrees"),
    };
    let flows = d.project.join(".busfactory/workflows");
    fs::create_dir_all(&flows).unwrap();
    fs::write(flows.join("hand.toml"), SOURCE).unwrap();
    d
}

const SOURCE: &str = "name = \"hand\"\n[[step]]\nagent = \"general\"\nprompt = \"{{input}}\"\n\
                      [[step]]\nagent = \"search\"\nprompt = \"{{prev.summary}}\"\n";

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A host over `root` whose `busfactory` writes one argument per line to `argv` and then runs
/// `then`.
fn host(root: &Path, then: &str) -> (Controls, PathBuf) {
    let cli = root.join("busfactory");
    let argv = root.join("argv");
    script(
        &cli,
        &format!("printf '%s\\n' \"$@\" >> '{}'\n{then}", argv.display()),
    );
    let controls = Controls::new(dirs(root), Ok(cli), root.join("logs"));
    (controls, argv)
}

fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn finished(c: &Controls) -> ControlsDto {
    wait(|| {
        let v = c.overview();
        v.launches.iter().all(|l| !l.running).then_some(v)
    })
}

/// A run of `hand` held for the handoff between its two steps, with no process on it.
fn held(d: &Dirs) -> (String, String, Vec<String>) {
    let wf = busfactory_core::workflow::Workflow::parse("hand", SOURCE).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let agents = busfactory_core::agent::discover::discover(None, empty.path(), None, &[], &[])
        .unwrap()
        .agents;
    let plan = busfactory_core::workflow::compile::compile(
        &wf,
        SOURCE,
        &agents,
        &busfactory_core::Redactor::new(),
    )
    .unwrap();
    let mut run = Run::create(&d.runs, &plan).unwrap();
    let keys: Vec<String> = run.scheduler().steps().map(|(k, _)| k.to_owned()).collect();
    for (key, provider) in keys.iter().zip(["anthropic", "openai"]) {
        run.apply(Input::SetAccount {
            step: key.clone(),
            provider: provider.into(),
            account: "main".into(),
        })
        .unwrap();
    }
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        step: keys[0].clone(),
        outcome: Outcome::Completed {
            artifact_valid: true,
        },
    })
    .unwrap();
    run.apply(Input::Advance).unwrap();
    let dir = d.runs.join(run.run_id().to_string());
    fs::write(dir.join("input.txt"), "task").unwrap();
    let holds = run.scheduler().pending(&keys[1]);
    assert!(!holds.is_empty());
    (run.run_id().to_string(), keys[1].clone(), holds)
}

#[test]
fn the_webview_gets_the_control_commands_by_name_and_no_plugin_312() {
    let permissions: Value = serde_json::from_str(&here("capabilities/default.json")).unwrap();
    let granted = permissions["permissions"].as_array().unwrap();
    for name in [
        "allow-provider-overview",
        "allow-provider-probe",
        "allow-run-cancel",
        "allow-run-overview",
        "allow-workflow-resume",
        "allow-workflow-start",
    ] {
        assert!(granted.contains(&json!(name)), "{name}");
    }
    assert!(granted.iter().all(|p| {
        let p = p.as_str().unwrap();
        p.starts_with("allow-") && !p.contains(':')
    }));
    assert!(!here("Cargo.toml").contains("tauri-plugin"));
}

#[test]
fn a_start_runs_the_command_with_its_arguments_built_here_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, argv) = host(tmp.path(), "exit 0");
    // A task that looks like flags stays one argument after `--`.
    c.start("hand", "--approve=x; rm -rf /").unwrap();
    finished(&c);
    let project = c.dirs.project.display().to_string();
    assert_eq!(
        fs::read_to_string(&argv)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "--cwd",
            &project,
            "workflow",
            "run",
            "--",
            "hand",
            "--approve=x; rm -rf /"
        ]
    );
}

#[test]
fn a_start_refuses_what_is_not_on_the_list_or_is_out_of_bounds_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, argv) = host(tmp.path(), "exit 0");
    let long = "x".repeat(MAX_TASK_BYTES + 1);
    for (name, task) in [
        ("nope", "t"),
        ("../hand", "t"),
        ("hand", ""),
        ("hand", "-"),
        ("hand", "a\0b"),
        ("hand", &long),
    ] {
        assert!(c.start(name, task).is_err(), "{name}");
    }
    assert!(!argv.exists());
    let none = Controls::new(
        c.dirs.clone(),
        Err("no command".into()),
        tmp.path().join("l"),
    );
    assert_eq!(none.start("hand", "t").unwrap_err(), "no command");
    assert_eq!(
        none.overview().workflows[0].start_blocked.as_deref(),
        Some("no command")
    );
}

#[test]
fn an_approval_has_to_name_what_the_step_is_held_for_right_now_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, argv) = host(tmp.path(), "exit 0");
    let (id, step, holds) = held(&c.dirs);
    let approve = |step: &str, holds: &[String]| {
        Some(Answer::Approve {
            step: step.to_owned(),
            holds: holds.to_vec(),
        })
    };
    assert!(c.resume(&id, None).unwrap_err().contains("held step"));
    assert!(c.resume(&id, approve(&step, &[])).is_err());
    assert!(c.resume(&id, approve("other", &holds)).is_err());
    assert!(c
        .resume(
            &id,
            Some(Answer::Reconcile {
                step: step.clone(),
                applied: true
            })
        )
        .is_err());
    assert!(c.resume("not-a-run", None).is_err());
    assert!(!argv.exists());
    c.resume(&id, approve(&step, &holds)).unwrap();
    finished(&c);
    let args = fs::read_to_string(&argv).unwrap();
    assert!(
        args.ends_with(&format!("workflow\nresume\n{id}\n--approve={step}\n")),
        "{args}"
    );
}

#[test]
fn only_a_run_this_app_is_on_can_be_cancelled_and_cancel_stops_it_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _) = host(tmp.path(), "exec sleep 30");
    let (id, step, holds) = held(&c.dirs);
    assert!(c.cancel(&id).unwrap_err().contains("not running"));
    c.resume(&id, Some(Answer::Approve { step, holds }))
        .unwrap();
    assert!(c.resume(&id, None).is_err());
    assert_eq!(c.overview().launches[0].run.as_deref(), Some(id.as_str()));
    c.cancel(&id).unwrap();
    let after = finished(&c);
    assert!(!after.launches[0].running);
}

#[test]
fn a_new_run_is_matched_to_its_process_by_the_pid_it_wrote_312() {
    let tmp = tempfile::tempdir().unwrap();
    let runs = tmp.path().join("state/workflow-runs");
    let id = "01890000-0000-7000-8000-000000000000";
    // As the scheduled path does: its pid goes into the run's directory.
    let (c, _) = host(
        tmp.path(),
        &format!(
            "mkdir -p '{d}'; printf %s $$ > '{d}/pid'; exec sleep 30",
            d = runs.join(id).display()
        ),
    );
    c.start("hand", "t").unwrap();
    let run = wait(|| c.overview().launches[0].run.clone());
    assert_eq!(run, id);
    c.cancel(id).unwrap();
    finished(&c);
}

#[test]
fn a_failed_start_shows_its_last_line_without_the_directories_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _) = host(tmp.path(), "echo \"error: $PWD/x is missing\" >&2; exit 2");
    c.start("hand", "t").unwrap();
    let after = finished(&c);
    assert_eq!(after.launches[0].exit_code, Some(2));
    let message = after.launches[0].message.clone().unwrap();
    assert!(message.contains("is missing"), "{message}");
    assert!(!message.contains(tmp.path().to_str().unwrap()), "{message}");
}

#[test]
fn a_command_others_can_write_is_not_run_312() {
    let tmp = tempfile::tempdir().unwrap();
    let cli = tmp.path().join("busfactory");
    script(&cli, "exit 0");
    let beside = Some(tmp.path().to_owned());
    assert_eq!(find_cli(beside.clone(), None).unwrap(), cli);
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(find_cli(beside, None).is_err());
    assert!(find_cli(None, Some("relative".into())).is_err());
}

#[test]
fn a_probe_of_something_not_installed_says_so_and_runs_nothing_312() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, argv) = host(tmp.path(), "exit 0");
    let probe = tauri::async_runtime::block_on(c.probe("org.example.none.here"));
    assert!(probe.problem.unwrap().contains("not installed"));
    assert!(probe.cli_version.is_none());
    assert!(!argv.exists());
}
