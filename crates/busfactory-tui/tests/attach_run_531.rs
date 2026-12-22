//! #531, the session's side of the attached-run tools: the four asks an attached agent sends
//! (start, status, cancel, resume) are the accepted attachment's and nobody else's, and they need the
//! session to have been started with --control-attach. What a start does with a workflow once the
//! session takes it is the run host of #530.

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use serde_json::Value as Json;

mod common;
use common::*;

fn rig(attach: bool) -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(attach, false);
    r
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
}

fn log_text(r: &Rig) -> String {
    r.app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

fn attach_and_accept(r: &mut Rig) {
    let event = Remote::Connected {
        client: "editor".into(),
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    call(
        r,
        Ask::Attach {
            claim: None,
            label: None,
            lineage: vec![],
            pid: Some(4123),
            cwd: None,
            requires: vec![],
            model: None,
            capacity: None,
        },
    )
    .unwrap();
    let log = log_text(r);
    let at = log.rfind("code ").unwrap() + 5;
    let line = format!("/attach accept {}", &log[at..at + 4]);
    remote::keyboard(
        &line,
        &mut r.app,
        &mut r.ui,
        std::time::Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap()
    .unwrap();
    r.settle();
}

fn asks() -> [Ask; 4] {
    [
        Ask::AttachedRun {
            name: "all-attached".into(),
            input: "go".into(),
        },
        Ask::AttachedRunStatus { run: None },
        Ask::AttachedRunCancel {
            run: "run-01A".into(),
        },
        Ask::AttachedRunResume {
            run_id: "01JCRUN0000000000000000001".into(),
            reconcile: vec![],
        },
    ]
}

#[test]
fn j531_a_client_that_never_attached_cannot_start_watch_cancel_or_resume() {
    let mut r = rig(true);
    for ask in asks() {
        let why = call(&mut r, ask).unwrap_err();
        assert!(why.contains("not attached"), "{why}");
    }
}

#[test]
fn j531_a_session_without_control_attach_refuses_all_four() {
    let mut r = rig(false);
    for ask in asks() {
        let why = call(&mut r, ask).unwrap_err();
        assert!(why.contains("--control-attach"), "{why}");
    }
}

#[test]
fn j531_status_of_an_accepted_client_with_no_run_is_an_empty_list_not_an_error() {
    let mut r = rig(true);
    attach_and_accept(&mut r);
    let out = call(&mut r, Ask::AttachedRunStatus { run: None }).unwrap();
    assert_eq!(out["runs"], serde_json::json!([]));
    let why = call(
        &mut r,
        Ask::AttachedRunStatus {
            run: Some("run-nope".into()),
        },
    )
    .unwrap_err();
    assert!(why.contains("no run"), "{why}");
}

#[test]
fn j531_a_start_of_a_workflow_that_does_not_exist_is_refused_and_logged_with_the_client() {
    let mut r = rig(true);
    attach_and_accept(&mut r);
    let why = call(
        &mut r,
        Ask::AttachedRun {
            name: "no-such-workflow".into(),
            input: String::new(),
        },
    )
    .unwrap_err();
    assert!(why.contains("no-such-workflow"), "{why}");
    assert!(
        log_text(&r).contains("attached (editor)"),
        "{}",
        log_text(&r)
    );
}

// The run host is the one #530 added: a start sends the same Command::Workflow the keyboard's
// /workflow run sends, which the session turns into RunWorkflow::run_without_lead. Its end to end
// run against a scripted attached client is crates/busfactory-core/tests/leadless_530.rs.

const ALL_ATTACHED: &str = "description = \"Two attached steps\"\n\n\
    [[step]]\nid = \"one\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"One {{input}}\"\n\n\
    [[step]]\nid = \"two\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"Two {{prev.summary}}\"\n";

fn with_workflow(name: &str, text: &str) -> Rig {
    use busfactory_core::{workflow, App, Msg};
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("project/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    let dirs = workflow::dirs(
        &root.path().join("project"),
        Some(&root.path().join("config")),
    );
    let mut app = App::new(busfactory_graph::mini::MiniGraph::new(), || {
        busfactory_testkit::tui::NOW
    });
    let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    app.step(Msg::WorkflowsLoaded {
        rows: workflow::rows(&dirs),
        shown: None,
        said: None,
    })
    .unwrap();
    let mut r = Rig::new(app, (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, false);
    r
}

fn sent_by(r: &mut Rig, ask: Ask) -> (Result<Json, String>, Vec<String>) {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    let mut seen = Vec::new();
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        seen.push(format!("{m:?}"));
        app.step(m)
    })
    .unwrap();
    r.settle();
    (rx.try_recv().expect("answered at once"), seen)
}

#[test]
fn j531_a_start_of_an_existing_workflow_sends_the_workflow_command_the_keyboard_sends() {
    let mut r = with_workflow("xl", ALL_ATTACHED);
    attach_and_accept(&mut r);
    let (answer, seen) = sent_by(
        &mut r,
        Ask::AttachedRun {
            name: "xl".into(),
            input: "check it".into(),
        },
    );
    assert_eq!(answer.unwrap()["state"], "starting");
    assert!(
        seen.iter()
            .any(|m| m == "Command(Workflow { name: \"xl\", input: \"check it\" })"),
        "{seen:?}"
    );
}

#[test]
fn j531_a_start_from_a_client_that_is_not_attached_sends_nothing() {
    let mut r = with_workflow("xl", ALL_ATTACHED);
    let (answer, seen) = sent_by(
        &mut r,
        Ask::AttachedRun {
            name: "xl".into(),
            input: String::new(),
        },
    );
    assert!(answer.unwrap_err().contains("not attached"));
    assert!(seen.iter().all(|m| !m.contains("Workflow {")), "{seen:?}");
}

#[test]
fn j531_status_answers_with_the_pool_the_queue_and_the_attached_sessions() {
    let mut r = with_workflow("xl", ALL_ATTACHED);
    attach_and_accept(&mut r);
    let out = call(&mut r, Ask::AttachedRunStatus { run: None }).unwrap();
    assert_eq!(
        out["queue"],
        serde_json::json!([]),
        "nothing queued yet: {out}"
    );
    assert_eq!(out["attached_sessions"][0]["client"], "editor", "{out}");
    assert_eq!(out["pool"][0]["capacity"], 1, "{out}");
}

const MIXED: &str = "description = \"One attached step, one on busfactory\"\n\n\
    [[step]]\nid = \"one\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"One {{input}}\"\n\n\
    [[step]]\nid = \"two\"\nagent = \"explore\"\nprompt = \"Two {{prev.summary}}\"\n";

#[test]
fn j531_a_start_of_a_workflow_with_a_busfactory_step_is_refused_and_sends_nothing() {
    // With a lead running, the keyboard's command would hand it to the lead and its account.
    let mut r = with_workflow("mixed", MIXED);
    attach_and_accept(&mut r);
    let (answer, seen) = sent_by(
        &mut r,
        Ask::AttachedRun {
            name: "mixed".into(),
            input: "go".into(),
        },
    );
    let why = answer.unwrap_err();
    assert!(
        why.contains("not runtime = \"attached\"") && why.contains("nothing was started"),
        "{why}"
    );
    assert!(seen.iter().all(|m| !m.contains("Workflow {")), "{seen:?}");
}

#[tokio::test]
async fn j531_a_start_names_only_the_run_it_added_never_an_older_one() {
    let mut r = with_workflow("xl", ALL_ATTACHED);
    let _dir = tool(&mut r, "xl", ALL_ATTACHED);
    attach_and_accept(&mut r);
    let host = r.ui.leadless.clone().unwrap();
    let older = host.0.run_without_lead("xl", "before", &host.1).to_string();
    // The rig's step does not reach the session's run host, so this start adds no run: the answer
    // must not hand back the older run as if it were this one.
    let (answer, _) = sent_by(
        &mut r,
        Ask::AttachedRun {
            name: "xl".into(),
            input: "now".into(),
        },
    );
    let answer = answer.unwrap();
    assert_ne!(answer["run"], older.as_str(), "{answer}");
    assert!(answer["run"].is_null(), "{answer}");
}

// The tool behind the handler: a real RunWorkflow with no scheduler and no attach handle, so a start
// ends as failed at once. The scripted-client runs (cancel mid-step, resume after a crash, a cancelled
// run refused) are crates/busfactory-core/tests/leadless_530.rs, which owns the host.
fn tool(r: &mut Rig, name: &str, text: &str) -> tempfile::TempDir {
    use busfactory_core::config::Hooks;
    use busfactory_core::{HookRunner, Limits, Orchestrator};
    let dir = tempfile::tempdir().unwrap();
    let wfs = dir.path().join(".busfactory/workflows");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join(format!("{name}.toml")), text).unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    std::mem::forget(rx);
    let orch = Orchestrator::new(Limits::default(), tx);
    let hooks = std::sync::Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        dir.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let tool = std::sync::Arc::new(busfactory_core::tools::RunWorkflow::new(
        orch,
        hooks,
        vec![wfs],
        None,
        None,
        None,
    ));
    r.ui.leadless = Some((tool, tokio_util::sync::CancellationToken::new()));
    dir
}

#[tokio::test]
async fn j531_status_cancel_and_resume_go_through_the_run_host() {
    let mut r = with_workflow("xl", ALL_ATTACHED);
    let _dir = tool(&mut r, "xl", ALL_ATTACHED);
    attach_and_accept(&mut r);
    let (host, _) = (r.ui.leadless.clone().unwrap(), ());
    let id = host.0.run_without_lead("xl", "go", &host.1).to_string();
    let seen = call(
        &mut r,
        Ask::AttachedRunStatus {
            run: Some(id.clone()),
        },
    )
    .unwrap();
    assert_eq!(seen["runs"][0]["workflow"], "xl", "{seen}");
    assert_eq!(seen["runs"][0]["run"], id.as_str());
    let all = call(&mut r, Ask::AttachedRunStatus { run: None }).unwrap();
    assert_eq!(all["runs"].as_array().unwrap().len(), 1, "{all}");
    // An id nobody started.
    let why = call(
        &mut r,
        Ask::AttachedRunCancel {
            run: "run-nope".into(),
        },
    )
    .unwrap_err();
    assert!(why.contains("no run"), "{why}");
    // A run that already ended has nothing to cancel.
    for _ in 0..200 {
        if host.0.leadless_runs()[0].state != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let why = call(&mut r, Ask::AttachedRunCancel { run: id }).unwrap_err();
    assert!(why.contains("not running"), "{why}");
    // A resume names a journal, and the host has no scheduler here.
    let why = call(
        &mut r,
        Ask::AttachedRunResume {
            run_id: "not-a-uuid".into(),
            reconcile: vec![],
        },
    )
    .unwrap_err();
    assert!(why.contains("journal id"), "{why}");
    let why = call(
        &mut r,
        Ask::AttachedRunResume {
            run_id: uuid::Uuid::nil().to_string(),
            reconcile: vec![("find".into(), true)],
        },
    )
    .unwrap_err();
    assert!(why.contains("no scheduler"), "{why}");
}
