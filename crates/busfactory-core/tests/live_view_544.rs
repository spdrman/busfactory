use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::distribution::{place_sessions, plan_with_roster};
use busfactory_core::route::durable::{watch, Input, Run};
use busfactory_core::route::sched::Outcome;
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use serde_json::{json, Value};

const READ_CHAIN: &str = r#"
name = "read-chain"
description = "two reads"

[[stop]]
id = "a"
driver = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"

[[stop]]
id = "b"
driver = "explore"
requires = ["repo_read"]
prompt = "Look again: {{stops.a.summary}}"
on_fail = "retry:1"
"#;

const POOL: &str = include_str!("../../../fixtures/routes/attached/pool-fanout.toml");

fn row<'a>(view: &'a Value, key: &str) -> &'a Value {
    view["stops"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stop"] == key)
        .unwrap_or_else(|| panic!("no {key} in {view}"))
}

#[test]
fn j544_a_rerun_stop_says_how_often_it_started_and_since_when_it_is_in_its_state() {
    let drivers = {
        let dir = tempfile::tempdir().unwrap();
        discover(None, dir.path(), None, &[], &[]).unwrap().drivers
    };
    let wf = Route::parse("t", READ_CHAIN).unwrap();
    let plan = compile(&wf, READ_CHAIN, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    let id = journey.journey_id().to_string();
    for stop in ["a", "b"] {
        journey
            .apply(Input::SetAccount {
                stop: stop.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            })
            .unwrap();
    }
    let ok = Outcome::Completed {
        artifact_valid: true,
    };
    let timeout = Outcome::Failed {
        retryable: true,
        reason: "timeout".into(),
    };
    journey.apply(Input::Advance).unwrap();
    journey
        .apply(Input::Report {
            stop: "a".into(),
            outcome: ok.clone(),
        })
        .unwrap();
    journey.apply(Input::Advance).unwrap();
    journey
        .apply(Input::Report {
            stop: "b".into(),
            outcome: timeout,
        })
        .unwrap();
    journey.apply(Input::Advance).unwrap();
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let (_, view) = watch(root.path(), &id).unwrap();
    let a = row(&view, "a");
    assert_eq!(a["attempts"], 2, "{view}");
    assert_eq!(row(&view, "b")["attempts"], 1, "{view}");
    let since = a["since_ms"]
        .as_u64()
        .unwrap_or_else(|| panic!("no since_ms: {view}"));
    assert!(since > 0 && since <= before, "{view}");
}

#[test]
fn j544_an_attached_stop_no_session_holds_yet_is_queued_and_the_one_a_session_holds_is_running() {
    let roster = ["explore", "plan"].map(|n| n.parse().unwrap());
    let plan = plan_with_roster(POOL, "pool-fanout", &roster).unwrap();
    let mut rows = vec![
        json!({"stop": "lane-a", "driver": "explore", "status": "running"}),
        json!({"stop": "lane-b", "driver": "explore", "status": "running"}),
        json!({"stop": "split", "driver": "plan", "status": "done"}),
    ];
    let queue = vec![
        json!({"stop": "explore", "state": "running", "session": "claude-a", "attempts": 1}),
        json!({"stop": "explore", "state": "queued", "session": null, "attempts": 0}),
    ];
    place_sessions(&mut rows, &plan, queue);
    assert_eq!(rows[0]["status"], "running");
    assert_eq!(rows[0]["session"], "claude-a");
    assert_eq!(rows[1]["status"], "queued", "{rows:?}");
    assert!(rows[1]["session"].is_null());
    assert_eq!(rows[2]["status"], "done");
}
