use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Reported};
use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::durable::{peek, Input, Run};
use busfactory_core::route::matrix::routing;
use busfactory_core::route::sched::Outcome;
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use serde_json::Value;

const TWO: &str = r#"name = "two"
description = "one attached stop"

[[stop]]
id = "look"
driver = "explore"
runtime = "attached"
prompt = "Look at {{input}}"
"#;

fn matrix_lines(reports: &[Value]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("two", TWO).unwrap();
    let plan = compile(&wf, TWO, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    journey.apply(Input::Advance).unwrap();
    journey
        .apply(Input::Report {
            stop: "look".into(),
            outcome: Outcome::Completed {
                artifact_valid: true,
            },
        })
        .unwrap();
    let seen = peek(root.path(), journey.journey_id()).unwrap();
    let sessions = BTreeMap::from([("look".to_owned(), "claude-a".to_owned())]);
    routing(&plan, &seen, &sessions, &[], &[], reports)
        .render(true)
        .join("\n")
}

fn finished_stop(reported: Option<Reported>, calls: usize) -> Value {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    let token = a
        .dispatch(None, "explore", "go", Duration::from_secs(60), now)
        .unwrap();
    a.next_stop("claude-a", now).unwrap();
    for _ in 0..calls {
        a.tool_call("claude-a", &token, "Read", now).unwrap();
    }
    if let Some(r) = reported {
        a.report_usage("claude-a", &token, &r, now).unwrap();
    }
    a.stop_result("claude-a", &token, "done", "ok", now)
        .unwrap();
    a.stops().iter().find(|s| s.token == token).unwrap().row()
}

#[test]
fn a_reporting_attached_stop_shows_its_tool_calls_and_tokens_in_the_matrix() {
    let row = finished_stop(
        Some(Reported {
            input_tokens: Some(1200),
            output_tokens: Some(340),
            model: None,
        }),
        2,
    );
    let text = matrix_lines(&[row]);
    assert!(text.contains("tool calls 2"), "{text}");
    assert!(text.contains("tokens 1200 in, 340 out"), "{text}");
    assert!(text.contains("cost not reported"), "{text}");
    assert!(!text.contains("tokens not reported"), "{text}");
}

#[test]
fn a_silent_attached_stop_says_not_reported_in_the_matrix_never_a_zero() {
    let row = finished_stop(None, 0);
    let text = matrix_lines(&[row]);
    assert!(
        text.contains("tool calls not reported, tokens not reported, cost not reported"),
        "{text}"
    );
    assert!(
        !text.contains("tool calls 0") && !text.contains("tokens 0"),
        "{text}"
    );
}

const SAME_DRIVER: &str = r#"name = "same"
description = "two attached stops of one driver"

[[stop]]
id = "first"
driver = "explore"
runtime = "attached"
prompt = "One {{input}}"

[[stop]]
id = "second"
driver = "explore"
runtime = "attached"
prompt = "Two {{stops.first.summary}}"

[[connection]]
from = "first"
to = "second"
"#;

fn same_driver_rows() -> Vec<Value> {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    for (stop, calls) in [("second", 5), ("first", 1)] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            busfactory_core::attach::Dispatch::Stop {
                name: "explore".into(),
                prompt: "go".into(),
                within: Duration::from_secs(60),
                session: None,
                about: Some(busfactory_core::attach::About {
                    journey: "r".into(),
                    route: "same".into(),
                    stop: stop.into(),
                }),
                reply,
            },
            now,
        );
        let token = a.stops().last().unwrap().token.clone();
        a.next_stop("claude-a", now).unwrap();
        for _ in 0..calls {
            a.tool_call("claude-a", &token, "Read", now).unwrap();
        }
        a.stop_result("claude-a", &token, "done", "ok", now)
            .unwrap();
    }
    a.stops().iter().map(|s| s.row()).collect()
}

#[test]
fn two_attached_stops_of_one_driver_keep_their_own_numbers_by_stop_id() {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("same", SAME_DRIVER).unwrap();
    let plan = compile(&wf, SAME_DRIVER, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    for stop in ["first", "second"] {
        journey
            .apply(Input::SetAccount {
                stop: stop.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            })
            .unwrap();
        journey.apply(Input::Advance).unwrap();
        journey
            .apply(Input::Report {
                stop: stop.into(),
                outcome: Outcome::Completed {
                    artifact_valid: true,
                },
            })
            .unwrap();
    }
    let seen = peek(root.path(), journey.journey_id()).unwrap();
    let sessions = BTreeMap::new();
    let lines: Vec<String> =
        routing(&plan, &seen, &sessions, &[], &[], &same_driver_rows()).render(true);
    let at = |stop: &str| lines.iter().position(|l| l == stop).unwrap();
    assert!(
        lines[at("first") + 1..at("second")]
            .join("\n")
            .contains("tool calls 1"),
        "{lines:?}"
    );
    assert!(
        lines[at("second") + 1..]
            .join("\n")
            .contains("tool calls 5"),
        "{lines:?}"
    );
}

#[test]
fn an_attached_stop_with_no_report_row_at_all_says_not_reported() {
    let text = matrix_lines(&[]);
    assert!(
        text.contains("tool calls not reported, tokens not reported, cost not reported"),
        "{text}"
    );
}

#[test]
fn the_stop_end_line_for_the_journey_output_carries_the_counts_or_not_reported() {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    let token = a
        .dispatch(None, "explore", "go", Duration::from_secs(60), now)
        .unwrap();
    a.next_stop("claude-a", now).unwrap();
    let silent = a
        .stops()
        .iter()
        .find(|s| s.token == token)
        .unwrap()
        .telemetry_line();
    assert_eq!(
        silent,
        "tool calls not reported, tokens not reported, cost not reported"
    );
    a.tool_call("claude-a", &token, "Read", now).unwrap();
    a.report_usage(
        "claude-a",
        &token,
        &Reported {
            input_tokens: Some(7),
            output_tokens: Some(3),
            model: None,
        },
        now,
    )
    .unwrap();
    let line = a
        .stops()
        .iter()
        .find(|s| s.token == token)
        .unwrap()
        .telemetry_line();
    assert_eq!(line, "tool calls 1, tokens 7 in, 3 out, cost not reported");
}

const LANES: &str = r#"name = "lanes"
description = "three attached lanes"

[[stop]]
id = "start"
driver = "plan"
runtime = "attached"
requires = ["repo_read"]
prompt = "Plan: {{input}}"

[[stop]]
id = "l1"
driver = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "One: {{stops.start.summary}}"

[[stop]]
id = "l2"
driver = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "Two: {{stops.start.summary}}"

[[stop]]
id = "l3"
driver = "explore"
runtime = "attached"
requires = ["repo_read"]
prompt = "Three: {{stops.start.summary}}"

[[stop]]
id = "join"
driver = "plan"
runtime = "attached"
requires = ["repo_read"]
prompt = "Join: {{stops.l1.summary}} {{stops.l2.summary}} {{stops.l3.summary}}"

[limits]
max_parallel = 4

[[connection]]
from = "start"
to = "l1"

[[connection]]
from = "start"
to = "l2"

[[connection]]
from = "start"
to = "l3"

[[connection]]
from = "l1"
to = "join"

[[connection]]
from = "l2"
to = "join"

[[connection]]
from = "l3"
to = "join"
"#;

fn lane_rows() -> Vec<Value> {
    let now = Instant::now();
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    for (stop, driver) in [
        ("start", "plan"),
        ("l1", "explore"),
        ("l2", "explore"),
        ("l3", "explore"),
        ("join", "plan"),
    ] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            busfactory_core::attach::Dispatch::Stop {
                name: driver.into(),
                prompt: "go".into(),
                within: Duration::from_secs(60),
                session: None,
                about: Some(busfactory_core::attach::About {
                    journey: "r".into(),
                    route: "lanes".into(),
                    stop: stop.into(),
                }),
                reply,
            },
            now,
        );
        let token = a.stops().last().unwrap().token.clone();
        a.next_stop("claude-a", now).unwrap();
        if stop == "l1" {
            a.tool_call("claude-a", &token, "Read", now).unwrap();
            let usage = Reported {
                input_tokens: Some(1200),
                output_tokens: Some(340),
                model: None,
            };
            a.report_usage("claude-a", &token, &usage, now).unwrap();
        }
        a.stop_result("claude-a", &token, "done", "ok", now)
            .unwrap();
    }
    a.stops().iter().map(|s| s.row()).collect()
}

#[test]
fn lanes_that_reported_nothing_are_not_counted_as_zero_in_the_collapsed_row() {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("lanes", LANES).unwrap();
    let plan = compile(&wf, LANES, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    let done = || Outcome::Completed {
        artifact_valid: true,
    };
    for stop in ["start", "l1", "l2", "l3", "join"] {
        journey
            .apply(Input::SetAccount {
                stop: stop.into(),
                provider: "anthropic".into(),
                account: "main".into(),
            })
            .unwrap();
    }
    journey.apply(Input::Advance).unwrap();
    journey
        .apply(Input::Report {
            stop: "start".into(),
            outcome: done(),
        })
        .unwrap();
    journey.apply(Input::Advance).unwrap();
    for lane in ["l1", "l2", "l3"] {
        journey
            .apply(Input::Report {
                stop: lane.into(),
                outcome: done(),
            })
            .unwrap();
    }
    journey.apply(Input::Advance).unwrap();
    journey
        .apply(Input::Report {
            stop: "join".into(),
            outcome: done(),
        })
        .unwrap();
    let seen = peek(root.path(), journey.journey_id()).unwrap();
    let m = routing(&plan, &seen, &BTreeMap::new(), &[], &[], &lane_rows());
    let opened = m.render(true);
    let at = |stop: &str| opened.iter().position(|l| l == stop).unwrap();
    assert!(
        opened[at("l1") + 2].contains("tool calls 1, tokens 1200 in, 340 out"),
        "{opened:?}"
    );
    let collapsed = m.render(false);
    let group = collapsed
        .iter()
        .position(|l| l.contains("Ctrl+O opens"))
        .unwrap();
    assert!(collapsed[group + 1].contains("3x"), "{collapsed:?}");
    assert_eq!(
        collapsed[group + 2].trim(),
        "tool calls not reported, tokens not reported, cost not reported",
        "{collapsed:?}"
    );
}
