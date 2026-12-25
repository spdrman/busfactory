use std::collections::BTreeMap;

use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::{compile, plan_hash};
use busfactory_core::route::durable::{peek, Input, Peek, Run};
use busfactory_core::route::matrix::routing;
use busfactory_core::route::sched::{Action, Outcome};
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use serde_json::{json, Value};

const FAN: &str = include_str!("../../../fixtures/routes/routing/fan-545.toml");

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("fan", FAN).unwrap();
    let mut plan = compile(&wf, FAN, &drivers, &Redactor::new()).unwrap();
    let decisions = plan["jev"]["decisions"].as_array_mut().unwrap();
    let l3 = decisions.iter_mut().find(|d| d["stop"] == "l3").unwrap();
    l3["request"]["candidates"] = json!(["cli.claude", "busfactory"]);
    plan["plan_hash"] = json!(plan_hash(&plan));
    plan
}

fn starts(shift: &mut Run) -> Vec<String> {
    let actions = shift.apply(Input::Advance).unwrap();
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Start { stop, .. } => Some(stop.clone()),
            Action::Stop { .. } => None,
        })
        .collect()
}

fn accounts(journey: &mut Run, keys: &[&str]) {
    for k in keys {
        journey
            .apply(Input::SetAccount {
                stop: (*k).into(),
                provider: "anthropic".into(),
                account: "main".into(),
            })
            .unwrap();
    }
}

fn report(journey: &mut Run, stop: &str, outcome: Outcome) {
    journey
        .apply(Input::Report {
            stop: stop.into(),
            outcome,
        })
        .unwrap();
}

fn done() -> Outcome {
    Outcome::Completed {
        artifact_valid: true,
    }
}

fn finished_journey(root: &std::path::Path) -> (uuid::Uuid, Value) {
    let plan = plan();
    let mut journey = Run::create(root, &plan).unwrap();
    accounts(&mut journey, &["start", "l1", "l2", "l3", "join"]);
    assert_eq!(starts(&mut journey), ["start"]);
    report(&mut journey, "start", done());
    let lanes = starts(&mut journey);
    assert_eq!(lanes.len(), 3, "{lanes:?}");
    report(&mut journey, "l1", done());
    report(
        &mut journey,
        "l2",
        Outcome::Failed {
            retryable: true,
            reason: "timeout".into(),
        },
    );
    report(&mut journey, "l3", done());
    assert_eq!(starts(&mut journey), ["l2"]);
    report(&mut journey, "l2", done());
    assert_eq!(starts(&mut journey), ["join"]);
    report(&mut journey, "join", done());
    (journey.journey_id(), plan)
}

fn on_one_clock(mut seen: Peek) -> Peek {
    for record in &mut seen.records {
        record.at_unix_ms = 1_000_000;
    }
    seen
}

#[test]
fn a_fan_out_run_with_a_retry_and_a_routed_stop_collapses_to_one_row_and_marks_both() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_journey(root.path());
    let seen = on_one_clock(peek(root.path(), id).unwrap());
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[], &[]);
    let text = m.render(false).join("\n");
    assert!(
        text.starts_with("placement matrix: fan (completed)"),
        "{text}"
    );
    assert!(
        text.contains("l1 to l3: 3 stops (3 rows, Ctrl+O opens)"),
        "{text}"
    );
    assert!(
        text.contains("explore · inherit · busfactory: 3x, under 1s, 1 rerun"),
        "{text}"
    );
    assert!(
        text.contains("explore · inherit · cli.claude: 1x, under 1s, ~ routed"),
        "{text}"
    );
    assert!(
        text.contains("    tokens not reported, cost not reported"),
        "{text}"
    );
    assert!(
        !text.contains("tokens 0") && !text.contains("cost 0"),
        "{text}"
    );
}

#[test]
fn opening_the_fan_out_lists_each_lane_and_only_the_retried_one_has_a_rerun() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_journey(root.path());
    let seen = on_one_clock(peek(root.path(), id).unwrap());
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[], &[]);
    let lines = m.render(true);
    let at = |stop: &str| lines.iter().position(|l| l == stop).unwrap();
    assert!(lines[at("l2") + 1].contains("2x") && lines[at("l2") + 1].contains("1 rerun"));
    assert!(!lines[at("l1") + 1].contains("rerun"));
    assert!(lines[at("l3") + 1].contains("~ routed"));
    assert!(!lines[at("l1") + 1].contains("~ routed"));
}

#[test]
fn attached_stops_name_their_session_and_the_pool_strip_shows_what_is_in_use() {
    let root = tempfile::tempdir().unwrap();
    let (id, plan) = finished_journey(root.path());
    let seen = on_one_clock(peek(root.path(), id).unwrap());
    let sessions = BTreeMap::from([("join".to_owned(), "claude-a".to_owned())]);
    let pool = [
        json!({"name": "claude-a", "capacity": 4}),
        json!({"name": "claude-b", "capacity": 2}),
    ];
    let queue = [json!({"stop": "plan", "state": "running", "session": "claude-a"})];
    let m = routing(&plan, &seen, &sessions, &pool, &queue, &[]);
    let text = m.render(true).join("\n");
    assert!(
        text.contains("pool: claude-a 1/4 in use, claude-b 0/2 in use"),
        "{text}"
    );
}
