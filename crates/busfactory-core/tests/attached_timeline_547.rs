use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Reported};
use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::timeline::{Kind, Row, Segment, Timeline, Totals};
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use serde_json::Value;

const TWO: &str = r#"name = "two"
description = "one attached, one not"

[[stop]]
id = "look"
driver = "explore"
runtime = "attached"
prompt = "Look at {{input}}"

[[stop]]
id = "write"
driver = "plan"
prompt = "Write: {{stops.look.summary}}"

[[connection]]
from = "look"
to = "write"
"#;

fn plan() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("two", TWO).unwrap();
    compile(&wf, TWO, &drivers, &Redactor::new()).unwrap()
}

fn chart() -> Timeline {
    let row = |stop: &str| Row {
        stop: stop.into(),
        critical: false,
        segments: vec![Segment {
            kind: Kind::Run,
            attempt: 1,
            start_ms: 0,
            end_ms: 100,
            open: false,
            failed: false,
        }],
        telemetry: None,
    };
    Timeline {
        rows: vec![row("look"), row("write")],
        totals: Totals {
            wall_ms: 100,
            stop_ms: 100,
            parallel: 1,
            widest: 1,
        },
    }
}

fn stop_row(reported: Option<Reported>, calls: usize) -> Value {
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
fn an_attached_row_gets_its_reported_counts_and_a_plain_row_gets_nothing() {
    let mut tl = chart();
    let row = stop_row(
        Some(Reported {
            input_tokens: Some(900),
            output_tokens: Some(100),
            model: None,
        }),
        3,
    );
    tl.attach_telemetry(&plan(), &[row]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls 3, tokens 900 in, 100 out, cost not reported")
    );
    assert_eq!(tl.rows[1].telemetry, None);
}

#[test]
fn rows_are_matched_by_stop_id_so_one_driver_twice_cannot_swap_numbers() {
    let mut tl = chart();
    let mut plan = plan();
    plan["stops"][1]["runtime"] = serde_json::json!("attached");
    plan["stops"][1]["driver"] = serde_json::json!("explore");
    let rows = [("write", 5), ("look", 1)].map(|(stop, calls)| {
        let mut r = stop_row(None, calls);
        r["stop"] = serde_json::json!(stop);
        r["route"] = serde_json::json!("two");
        r
    });
    tl.attach_telemetry(&plan, &rows);
    assert!(tl.rows[0]
        .telemetry
        .as_deref()
        .unwrap()
        .starts_with("tool calls 1,"));
    assert!(tl.rows[1]
        .telemetry
        .as_deref()
        .unwrap()
        .starts_with("tool calls 5,"));
}

#[test]
fn an_attached_row_with_nothing_reported_says_not_reported() {
    let mut tl = chart();
    tl.attach_telemetry(&plan(), &[stop_row(None, 0)]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls not reported, tokens not reported, cost not reported")
    );
}

#[test]
fn an_attached_row_with_no_stop_row_yet_says_not_reported() {
    let mut tl = chart();
    tl.attach_telemetry(&plan(), &[]);
    assert_eq!(
        tl.rows[0].telemetry.as_deref(),
        Some("tool calls not reported, tokens not reported, cost not reported")
    );
}
