mod common;

use std::time::Instant;

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{Input, Run};
use busfactory_core::workflow::sched::Outcome;
use busfactory_core::workflow::Workflow;
use busfactory_core::*;
use busfactory_tui::app::{sync, terminal_events, CtrlC};
use busfactory_tui::workflows::follow;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers as M};

const CHAIN: &str = r#"
name = "read-chain"
description = "two reads"

[[step]]
id = "a"
agent = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"

[[step]]
id = "b"
agent = "explore"
requires = ["repo_read"]
prompt = "Look again: {{steps.a.summary}}"

[approvals]
required_for = ["repo_read"]
"#;

fn press(r: &mut Rig, code: K, mods: M) {
    let done = terminal_events(
        vec![Event::Key(KeyEvent::new(code, mods))],
        &mut r.app,
        &mut r.ui,
        &mut r.input,
        &mut CtrlC::default(),
        false,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap();
    for m in &done.follow {
        follow(m, &mut r.ui, &r.app, None);
    }
    sync(&mut r.ui, &r.input);
    r.settle();
}

fn command(r: &mut Rig, line: &str) {
    r.type_text(line);
    press(r, K::Enter, M::NONE);
}

fn drive(run: &mut Run, input: Input) {
    run.apply(input).unwrap();
}

fn journal(finished: bool) -> (tempfile::TempDir, Run) {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("t", CHAIN).unwrap();
    let plan = compile(&wf, CHAIN, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    for k in ["a", "b"] {
        drive(
            &mut run,
            Input::SetAccount {
                step: k.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            },
        );
    }
    let ok = Outcome::Completed {
        artifact_valid: true,
    };
    for k in ["a", "b"] {
        drive(&mut run, Input::Advance);
        drive(
            &mut run,
            Input::Approve {
                step: k.into(),
                by: "rom".into(),
            },
        );
        drive(&mut run, Input::Advance);
        if finished || k == "b" {
            let step = k.to_owned();
            drive(
                &mut run,
                Input::Report {
                    step,
                    outcome: ok.clone(),
                },
            );
        }
        if !finished {
            break;
        }
    }
    (root, run)
}

fn rig(root: &tempfile::TempDir) -> Rig {
    let mut r = Rig::new(session(), (98, 46), Theme::recording());
    r.ui.journals = Some(root.path().to_path_buf());
    r
}

#[test]
fn timeline_546_the_command_opens_the_panel_for_a_running_run() {
    let (root, run) = journal(false);
    let mut r = rig(&root);
    command(&mut r, &format!("/workflow timeline {}", run.run_id()));
    let text = r.text();
    assert!(text.contains("timeline"), "{text}");
    assert!(
        text.contains("queued") && text.contains("parallel"),
        "{text}"
    );
    assert!(text.contains("▸"), "{text}");
}

#[test]
fn timeline_546_the_command_opens_the_panel_for_a_recorded_run() {
    let (root, run) = journal(true);
    let id = run.run_id();
    drop(run);
    let mut r = rig(&root);
    command(&mut r, &format!("/workflow timeline {id}"));
    let text = r.text();
    assert!(text.contains("◆ a") && text.contains("◆ b"), "{text}");
    assert!(text.contains("wall") && text.contains("steps"), "{text}");
    assert!(text.contains("▒"), "{text}");
    assert!(!text.contains("▸"), "{text}");
}

#[test]
fn timeline_546_ctrl_t_switches_between_the_diagram_and_the_timeline() {
    let (root, run) = journal(true);
    let id = run.run_id();
    drop(run);
    let mut r = rig(&root);
    command(&mut r, &format!("/workflow timeline {id}"));
    assert!(r.text().contains("parallel"), "{}", r.text());
    press(&mut r, K::Char('t'), M::CONTROL);
    assert!(!r.text().contains("parallel"), "{}", r.text());
    press(&mut r, K::Char('t'), M::CONTROL);
    assert!(r.text().contains("parallel"), "{}", r.text());
}

fn shown(r: &Rig) -> (bool, bool) {
    let f = r.ui.flow.as_ref().unwrap();
    (f.timeline, f.routing)
}

#[test]
fn timeline_546_ctrl_r_and_ctrl_t_switch_each_other_off() {
    let (root, run) = journal(true);
    let id = run.run_id();
    drop(run);
    let mut r = rig(&root);
    command(&mut r, &format!("/workflow timeline {id}"));
    assert_eq!(shown(&r), (true, false));
    press(&mut r, K::Char('r'), M::CONTROL);
    assert_eq!(shown(&r), (false, true));
    press(&mut r, K::Char('t'), M::CONTROL);
    assert_eq!(shown(&r), (true, false));
}

#[test]
fn timeline_546_the_command_switches_the_matrix_off() {
    let (root, run) = journal(true);
    let id = run.run_id();
    drop(run);
    let mut r = rig(&root);
    command(&mut r, &format!("/workflow timeline {id}"));
    press(&mut r, K::Char('r'), M::CONTROL);
    assert_eq!(shown(&r), (false, true));
    command(&mut r, "/workflow timeline");
    assert_eq!(shown(&r), (true, false));
}

#[test]
fn timeline_546_the_command_with_no_run_and_nothing_drawn_says_so() {
    let (root, _run) = journal(true);
    let mut r = rig(&root);
    command(&mut r, "/workflow timeline");
    let text = r.text();
    assert!(text.contains("no workflow is drawn"), "{text}");
    assert!(r.ui.flow.is_none());
}
