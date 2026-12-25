//! #494: `session_send` says which run the prompt belongs to and where it stands, and
//! `session_status` lists the sends that are still waiting on a busy lead.

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_list, as_str};
use busfactory_core::state::SHIFTS_ORDER;
use busfactory_core::{App, Msg, Role};
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::{Graph, Value};
use busfactory_testkit::tui::{poke, shift_id, start, NOW};
use busfactory_tui::{remote, Theme, Ui};
use serde_json::Value as Json;

fn rig() -> (App<MiniGraph>, Ui) {
    let mut app = App::new(MiniGraph::new(), || NOW);
    let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    app.set_session_view(
        Some("--model sonnet"),
        (Some("opus 5.5"), true),
        (Some("jev"), true),
    )
    .unwrap();
    app.step(Msg::SubmitPrompt {
        text: "edits + runs tests".into(),
    })
    .unwrap();
    start(&mut app, 1, "lead", Role::Lead, "Sonnet 5.5");
    (app, Ui::new(Theme::recording()))
}

fn call(app: &mut App<MiniGraph>, ui: &mut Ui, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(app, ui, event, false, &mut |a, m| a.step(m)).unwrap();
    rx.try_recv().expect("every call is answered at once")
}

fn send(app: &mut App<MiniGraph>, ui: &mut Ui, text: &str) -> Json {
    call(app, ui, Ask::Send { text: text.into() }).unwrap()
}

fn status(app: &mut App<MiniGraph>, ui: &mut Ui) -> Json {
    call(app, ui, Ask::Status).unwrap()
}

#[test]
fn j494_a_send_to_a_busy_lead_names_the_lead_run_and_its_place_in_line() {
    let (mut app, mut ui) = rig();
    let a = send(&mut app, &mut ui, "first");
    assert_eq!(a["accepted"], true, "{a}");
    assert_eq!(a["shift"], shift_id(1).to_string(), "{a}");
    assert_eq!(a["lead_busy"], true, "{a}");
    assert_eq!(a["position"], 1, "{a}");
}

#[test]
fn j494_two_sends_while_the_lead_runs_get_distinct_ids_and_a_queued_entry_each() {
    let (mut app, mut ui) = rig();
    let a = send(&mut app, &mut ui, "first");
    let b = send(&mut app, &mut ui, "second");
    assert_ne!(a["send"], b["send"], "{a} {b}");
    assert!(a["send"].is_u64() && b["send"].is_u64(), "{a} {b}");
    assert_eq!(b["position"], 2, "{b}");
    let queued = status(&mut app, &mut ui)["queued"].clone();
    let queued = queued.as_array().expect("queued is a list");
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert_eq!(queued[1]["send"], b["send"]);
    assert_eq!(queued[1]["position"], 2);
    assert_eq!(queued[1]["shift"], shift_id(1).to_string());
    assert_eq!(queued[1]["client"], "editor");
}

#[test]
fn j494_status_has_an_empty_queued_list_when_nothing_waits() {
    let (mut app, mut ui) = rig();
    let s = status(&mut app, &mut ui);
    assert_eq!(s["queued"], serde_json::json!([]), "{s}");
}

#[test]
fn j494_a_send_that_starts_a_run_returns_that_runs_id_at_position_zero() {
    let (mut app, mut ui) = rig();
    let a = send(&mut app, &mut ui, "@driver-search find the call sites");
    let runs = as_list(app.graph.read_key(SHIFTS_ORDER).unwrap())
        .iter()
        .filter_map(as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(a["shift"], runs.last().unwrap().as_str(), "{a}");
    assert_ne!(a["shift"], shift_id(1).to_string(), "{a}");
    assert_eq!(a["position"], 0, "{a}");
    assert_eq!(status(&mut app, &mut ui)["queued"], serde_json::json!([]));
}

#[test]
fn j494_a_send_to_an_idle_lead_is_not_queued() {
    let (mut app, mut ui) = rig();
    poke(
        &mut app,
        &format!("model:shift:{}:status", shift_id(1)),
        Value::Str("completed".into()),
    );
    let a = send(&mut app, &mut ui, "again");
    assert_eq!(a["shift"], shift_id(1).to_string(), "{a}");
    assert_eq!(a["lead_busy"], false, "{a}");
    assert_eq!(a["position"], 0, "{a}");
    assert_eq!(status(&mut app, &mut ui)["queued"], serde_json::json!([]));
}

#[test]
fn j494_the_queue_empties_once_the_lead_is_done() {
    let (mut app, mut ui) = rig();
    send(&mut app, &mut ui, "first");
    poke(
        &mut app,
        &format!("model:shift:{}:status", shift_id(1)),
        Value::Str("completed".into()),
    );
    assert_eq!(status(&mut app, &mut ui)["queued"], serde_json::json!([]));
}
