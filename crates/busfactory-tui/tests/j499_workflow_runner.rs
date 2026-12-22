//! #499: `/workflow list` and `show` in the session ask which runner starts a workflow (like the CLI
//! and the MCP list since #484), so a workflow the scheduler runs is a normal row with its runner,
//! and an error stays only for a workflow neither runner can start.

mod common;

use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_list, as_str, get};
use busfactory_core::*;
use busfactory_graph::Graph;
use busfactory_tui::workflows::{apply, WorkflowFiles};
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::KeyCode as K;
use serde_json::Value as Json;

const SCHEDULED: &str = "description = \"Plan, then build in a worktree\"\n\n\
    [[step]]\nid = \"plan\"\nagent = \"plan\"\nprompt = \"Plan {{input}}\"\n\n\
    [[step]]\nid = \"build\"\nagent = \"explore\"\nparent = \"plan\"\nisolation = \"git_worktree\"\n\
    prompt = \"Build {{prev.summary}}\"\n";
const CHAIN: &str = "description = \"Look, then plan\"\n\n\
    [[step]]\nagent = \"explore\"\nprompt = \"Look at {{input}}\"\n\n\
    [[step]]\nagent = \"plan\"\nprompt = \"Plan {{prev.summary}}\"\n";
const NEITHER: &str = "description = \"One step on openrouter\"\n\n\
    [[step]]\nagent = \"plan\"\nruntime = \"openrouter\"\nprompt = \"Plan this: {{input}}\"\n";

fn rig_in(root: &Path) -> (Rig, WorkflowFiles) {
    let mut app = session();
    with_agents(&mut app, &["explore", "plan"]);
    let dir = root.join("project/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in [
        ("planviewer", SCHEDULED),
        ("review", CHAIN),
        ("hosted", NEITHER),
    ] {
        std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }
    let files = WorkflowFiles {
        dirs: workflow::dirs(&root.join("project"), Some(&root.join("config"))),
        cap: 32_768,
        redactor: Redactor::default(),
    };
    (Rig::new(app, (120, 40), Theme::recording()), files)
}

/// What the terminal loop does with a file command.
fn answer(r: &mut Rig, files: &WorkflowFiles, line: &str) {
    r.type_text(line);
    for m in r.key(K::Enter) {
        if let Msg::Command(Command::WorkflowFile(op)) = m {
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            for a in apply(&op, &r.app, files, at) {
                r.app.step(a).unwrap();
            }
        }
    }
    r.settle();
}

fn row(r: &Rig, name: &str) -> busfactory_graph::Value {
    let rows = r
        .app
        .graph
        .read_key("model:workflows")
        .map(as_list)
        .unwrap_or(&[])
        .to_vec();
    rows.into_iter()
        .find(|w| get(w, "name").and_then(as_str) == Some(name))
        .unwrap_or_else(|| panic!("no row {name}"))
}

#[test]
fn j499_a_scheduler_workflow_is_a_row_with_its_runner_and_no_error() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    answer(&mut r, &files, "/workflow list");
    let w = row(&r, "planviewer");
    assert_eq!(
        get(&w, "error"),
        Some(&busfactory_graph::Value::Null),
        "{w:?}"
    );
    assert_eq!(
        get(&w, "runner").and_then(as_str),
        Some("scheduler"),
        "{w:?}"
    );
    assert_eq!(
        get(&row(&r, "review"), "runner").and_then(as_str),
        Some("chain")
    );
}

#[test]
fn j499_a_workflow_neither_runner_can_start_keeps_its_error() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    answer(&mut r, &files, "/workflow list");
    let w = row(&r, "hosted");
    let why = get(&w, "error").and_then(as_str).unwrap_or_default();
    assert!(why.contains("openrouter"), "{w:?}");
    assert_eq!(
        get(&w, "runner"),
        Some(&busfactory_graph::Value::Null),
        "{w:?}"
    );
}

#[test]
fn j499_the_workflows_screen_shows_the_runner_not_an_error() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    answer(&mut r, &files, "/workflow list");
    let text = r.text();
    let line = text
        .lines()
        .find(|l| l.contains("planviewer"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("scheduler"), "{line}");
    assert!(
        !line.contains("not runnable") && !line.contains("nothing was started"),
        "{line}"
    );
    let hosted = text
        .lines()
        .find(|l| l.contains("hosted"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(hosted.contains("not runnable"), "{hosted}");
}

#[test]
fn j499_show_says_which_runner_and_no_error_for_a_scheduler_workflow() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    answer(&mut r, &files, "/workflow show planviewer");
    let text = r.text();
    assert!(text.contains("scheduler"), "{text}");
    assert!(!text.contains("not runnable"), "{text}");
}

fn call(r: &mut Rig, line: &str) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask: Ask::Command { line: line.into() },
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
}

#[test]
fn j499_the_session_command_list_and_show_carry_runner_and_no_error() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    answer(&mut r, &files, "/workflow list");
    r.key(K::Esc);
    let out = call(&mut r, "/workflow list").unwrap();
    let all = out["workflows"].as_array().unwrap();
    let w = all.iter().find(|w| w["name"] == "planviewer").unwrap();
    assert!(w["error"].is_null(), "{out}");
    assert_eq!(w["runner"], "scheduler", "{out}");
    let one = call(&mut r, "/workflow show planviewer").unwrap();
    assert!(one["workflow"]["error"].is_null(), "{one}");
    assert_eq!(one["workflow"]["runner"], "scheduler", "{one}");
    let h = all.iter().find(|w| w["name"] == "hosted").unwrap();
    assert!(h["error"].as_str().unwrap().contains("openrouter"), "{out}");
}
