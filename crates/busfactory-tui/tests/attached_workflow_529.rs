//! #529: `/workflow run` on a workflow whose every step is `runtime = "attached"` does not need a
//! lead or an account. The parser used to refuse it before it looked at the steps.

mod common;

use busfactory_core::*;
use busfactory_graph::mini::MiniGraph;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const ALL_ATTACHED: &str = "description = \"Seven attached steps, shortened\"\n\n\
    [[step]]\nid = \"one\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"One {{input}}\"\n\n\
    [[step]]\nid = \"two\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"Two {{prev.summary}}\"\n";

const MIXED: &str = "description = \"One attached, one not\"\n\n\
    [[step]]\nid = \"one\"\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"One {{input}}\"\n\n\
    [[step]]\nid = \"two\"\nagent = \"explore\"\nprompt = \"Two {{prev.summary}}\"\n";

/// A fresh install: only the built-in fake account, no run, and the workflows on disk loaded.
fn fresh(files: &[(&str, &str)]) -> Rig {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("project/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }
    let dirs = workflow::dirs(
        &root.path().join("project"),
        Some(&root.path().join("config")),
    );
    let mut app = App::new(MiniGraph::new(), || busfactory_testkit::tui::NOW);
    let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    app.step(Msg::AccountsReloaded {
        accounts: vec![AccountView {
            name: AccountName("fake".into()),
            provider: "fake".into(),
            label: "fake".into(),
            default_model: None,
            key_ref: "none".into(),
            models: vec![],
        }],
    })
    .unwrap();
    app.step(Msg::WorkflowsLoaded {
        rows: workflow::rows(&dirs),
        shown: None,
        said: None,
    })
    .unwrap();
    Rig::new(app, (100, 40), Theme::recording())
}

fn line(r: &mut Rig, text: &str) -> Vec<Msg> {
    r.type_text(text);
    r.key(K::Enter)
}

#[test]
fn all_attached_workflow_runs_with_only_the_fake_account() {
    for text in ["/workflow run xl check it", "/workflow xl check it"] {
        let mut r = fresh(&[("xl", ALL_ATTACHED)]);
        let sent = line(&mut r, text);
        let notice = r.ui.prompt.notice.clone().unwrap_or_default();
        assert!(!notice.contains("needs a lead"), "{text}: {notice:?}");
        assert!(
            names(&sent)
                .iter()
                .any(|m| m == "Command(Workflow { name: \"xl\", input: \"check it\" })"),
            "{text}: {sent:?}"
        );
    }
}

#[test]
fn all_attached_workflow_with_no_input_runs_too() {
    let mut r = fresh(&[("xl", ALL_ATTACHED)]);
    let sent = line(&mut r, "/workflow run xl");
    assert!(
        names(&sent)
            .iter()
            .any(|m| m == "Command(Workflow { name: \"xl\", input: \"\" })"),
        "{sent:?}"
    );
}

#[test]
fn a_workflow_with_one_attached_step_still_needs_a_lead() {
    let mut r = fresh(&[("mixed", MIXED)]);
    let sent = line(&mut r, "/workflow run mixed go");
    let notice = r.ui.prompt.notice.clone().unwrap_or_default();
    assert!(notice.contains("busfactory account add"), "{notice:?}");
    assert!(
        sent.iter()
            .all(|m| !matches!(m, Msg::Command(Command::Workflow { .. }))),
        "{sent:?}"
    );
}

#[test]
fn an_unknown_name_still_needs_a_lead() {
    let mut r = fresh(&[("xl", ALL_ATTACHED)]);
    let sent = line(&mut r, "/workflow run nothere go");
    let notice = r.ui.prompt.notice.clone().unwrap_or_default();
    assert!(notice.contains("busfactory account add"), "{notice:?}");
    assert!(
        sent.iter()
            .all(|m| !matches!(m, Msg::Command(Command::Workflow { .. }))),
        "{sent:?}"
    );
}
