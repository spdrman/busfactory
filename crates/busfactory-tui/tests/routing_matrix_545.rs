mod common;

use std::time::Instant;

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::{compile, plan_hash};
use busfactory_core::workflow::distribution;
use busfactory_core::workflow::durable::{Input, Run};
use busfactory_core::workflow::sched::{Action, Outcome};
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;
use busfactory_testkit::assert_frame;
use busfactory_tui::app::{sync, terminal_events, CtrlC};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers as M};
use serde_json::json;

const FAN: &str = include_str!("../../../fixtures/workflows/routing/fan-545.toml");

fn press(r: &mut Rig, code: K, mods: M) {
    terminal_events(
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
    sync(&mut r.ui, &r.input);
    r.settle();
}

fn run_of_the_fan_out(root: &std::path::Path) -> (String, serde_json::Value) {
    busfactory_core::workflow::durable::pin_clock(1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("fan", FAN).unwrap();
    let mut plan = compile(&wf, FAN, &agents, &Redactor::new()).unwrap();
    let decisions = plan["jev"]["decisions"].as_array_mut().unwrap();
    let l3 = decisions.iter_mut().find(|d| d["step"] == "l3").unwrap();
    l3["request"]["candidates"] = json!(["cli.claude", "busfactory"]);
    plan["plan_hash"] = json!(plan_hash(&plan));
    let mut run = Run::create(root, &plan).unwrap();
    let started = |run: &mut Run| -> Vec<String> {
        run.apply(Input::Advance)
            .unwrap()
            .iter()
            .filter_map(|a| match a {
                Action::Start { step, .. } => Some(step.clone()),
                Action::Stop { .. } => None,
            })
            .collect()
    };
    let report = |run: &mut Run, step: &str, outcome: Outcome| {
        run.apply(Input::Report {
            step: step.into(),
            outcome,
        })
        .unwrap();
    };
    let done = || Outcome::Completed {
        artifact_valid: true,
    };
    for k in ["start", "l1", "l2", "l3", "join"] {
        run.apply(Input::SetAccount {
            step: k.into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    }
    started(&mut run);
    report(&mut run, "start", done());
    started(&mut run);
    report(&mut run, "l1", done());
    report(
        &mut run,
        "l2",
        Outcome::Failed {
            retryable: true,
            reason: "timeout".into(),
        },
    );
    report(&mut run, "l3", done());
    started(&mut run);
    report(&mut run, "l2", done());
    started(&mut run);
    report(&mut run, "join", done());
    (run.run_id().to_string(), plan)
}

fn rig(root: &std::path::Path) -> Rig {
    let mut app = session();
    with_agents(&mut app, &["explore", "plan"]);
    let mut r = Rig::new(app, (120, 40), Theme::recording());
    r.ui.journals = Some(root.to_path_buf());
    r
}

#[test]
fn ctrl_r_swaps_the_diagram_for_the_routing_matrix_and_back() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = run_of_the_fan_out(root.path());
    let mut r = rig(root.path());
    let mut flow = distribution::flow(&plan, None);
    flow["run"] = json!(id);
    r.ui.open_flow(&flow, None);
    r.settle();
    assert!(!r.text().contains("routing matrix"), "{}", r.text());

    press(&mut r, K::Char('r'), M::CONTROL);
    let text = r.text();
    assert!(text.contains("routing matrix"), "{text}");
    assert!(
        text.contains("l1 to l3: 3 steps (3 rows, Ctrl+O opens)"),
        "{text}"
    );
    assert!(
        text.contains("tokens not reported, cost not reported"),
        "{text}"
    );
    assert!(
        text.contains("1 rerun") && text.contains("~ routed"),
        "{text}"
    );
    assert_frame!(r.frame(), "routing_matrix_545_collapsed");

    press(&mut r, K::Char('o'), M::CONTROL);
    let text = r.text();
    assert!(!text.contains("3 rows, Ctrl+O opens"), "{text}");
    assert!(
        text.contains("explore · inherit · busfactory: 2x, under 1s, 1 rerun"),
        "{text}"
    );
    assert_frame!(r.frame(), "routing_matrix_545_opened");

    press(&mut r, K::Char('r'), M::CONTROL);
    assert!(!r.text().contains("routing matrix"), "{}", r.text());
}
