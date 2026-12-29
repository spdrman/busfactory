use busfactory_core::ids::AccountName;
use busfactory_core::live::{CliEnd, CliState, CliTelemetry, Usage, Wait};
use busfactory_core::redact::Redactor;
use busfactory_trace::otel_cli::to_otlp;
use serde_json::Value;
use uuid::Uuid;

const JOURNEY: Uuid = Uuid::from_u128(0x800);

fn row(cli: u128, state: CliState) -> CliTelemetry {
    CliTelemetry {
        journey: JOURNEY,
        route: "fix".to_owned(),
        cli: Uuid::from_u128(cli),
        stop: format!("stop-{cli}"),
        attempt: 1,
        account: "claude".to_owned(),
        state,
        needs_person: false,
        started_ms: 1_800_000_000_000,
        ended_ms: None,
        in_state_ms: 0,
        stop_ms: 0,
        usage: None,
        stalled: false,
        failure: None,
    }
}

fn spans(body: &Value) -> Vec<&Value> {
    body["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap()
        .iter()
        .collect()
}

fn attr<'a>(span: &'a Value, key: &str) -> Option<&'a Value> {
    span["attributes"]
        .as_array()?
        .iter()
        .find(|a| a["key"] == key)
        .map(|a| &a["value"])
}

fn of_stop<'a>(all: &[&'a Value], stop: &str) -> &'a Value {
    all.iter()
        .copied()
        .find(|s| attr(s, "busfactory.stop").is_some_and(|v| v["stringValue"] == stop))
        .unwrap_or_else(|| panic!("no span for {stop}"))
}

#[test]
fn a_run_span_holds_one_span_per_cli_under_the_journey_trace() {
    let rows = [row(1, CliState::Idle), row(2, CliState::Working)];
    let body = to_otlp(JOURNEY, "fix", &rows, &Redactor::new());
    let all = spans(&body);
    assert_eq!(all.len(), 3);
    let trace = format!("{:032x}", JOURNEY.as_u128());
    assert!(all.iter().all(|s| s["traceId"] == trace.as_str()));
    let run = all
        .iter()
        .find(|s| s["name"] == "busfactory.route.run")
        .unwrap();
    assert_eq!(
        attr(run, "busfactory.journey_id").unwrap()["stringValue"],
        JOURNEY.to_string()
    );
    for cli in all.iter().filter(|s| s["name"] == "busfactory.cli") {
        assert_eq!(cli["parentSpanId"], run["spanId"]);
    }
    assert_eq!(
        all.iter().filter(|s| s["name"] == "busfactory.cli").count(),
        2
    );
}

#[test]
fn the_same_rows_give_the_same_ids() {
    let rows = [row(1, CliState::Idle)];
    let a = to_otlp(JOURNEY, "fix", &rows, &Redactor::new());
    let b = to_otlp(JOURNEY, "fix", &rows, &Redactor::new());
    assert_eq!(a, b);
}

#[test]
fn usage_keeps_its_quality_and_an_unknown_number_is_sent_without_a_value() {
    let mut known = row(1, CliState::Idle);
    known.usage = Some(Usage {
        input_tokens: 120,
        output_tokens: 30,
        cache_read_tokens: 0,
        cache_write_tokens: 5,
        estimated_cost_usd: Some(0.25),
    });
    let mut tokens_only = row(2, CliState::Idle);
    tokens_only.usage = Some(Usage {
        input_tokens: 7,
        ..Usage::default()
    });
    let unknown = row(3, CliState::Idle);
    let body = to_otlp(
        JOURNEY,
        "fix",
        &[known, tokens_only, unknown],
        &Redactor::new(),
    );
    let all = spans(&body);

    let a = of_stop(&all, "stop-1");
    assert_eq!(
        attr(a, "busfactory.usage.input_tokens").unwrap()["intValue"],
        "120"
    );
    assert_eq!(
        attr(a, "busfactory.usage.cache_write_tokens").unwrap()["intValue"],
        "5"
    );
    assert_eq!(
        attr(a, "busfactory.usage.input_tokens.quality").unwrap()["stringValue"],
        "derived"
    );
    assert_eq!(
        attr(a, "busfactory.usage.cost_usd").unwrap()["doubleValue"],
        0.25
    );
    assert_eq!(
        attr(a, "busfactory.usage.cost_usd.quality").unwrap()["stringValue"],
        "estimated"
    );

    let b = of_stop(&all, "stop-2");
    assert_eq!(
        attr(b, "busfactory.usage.input_tokens").unwrap()["intValue"],
        "7"
    );
    assert!(attr(b, "busfactory.usage.cost_usd").is_none());
    assert_eq!(
        attr(b, "busfactory.usage.cost_usd.quality").unwrap()["stringValue"],
        "unknown"
    );

    let c = of_stop(&all, "stop-3");
    for name in [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "cost_usd",
    ] {
        assert!(
            attr(c, &format!("busfactory.usage.{name}")).is_none(),
            "{name} is sent as a number"
        );
        assert_eq!(
            attr(c, &format!("busfactory.usage.{name}.quality")).unwrap()["stringValue"],
            "unknown"
        );
    }
}

#[test]
fn a_cli_span_says_state_attempt_stall_and_whether_a_person_is_needed() {
    let mut waits = row(
        1,
        CliState::Waiting {
            wait: Wait::Permission {
                tool: Some("Bash".to_owned()),
                subagent: None,
            },
        },
    );
    waits.needs_person = true;
    waits.stalled = true;
    waits.attempt = 3;
    let body = to_otlp(JOURNEY, "fix", &[waits], &Redactor::new());
    let all = spans(&body);
    let s = of_stop(&all, "stop-1");
    assert_eq!(
        attr(s, "busfactory.cli.state").unwrap()["stringValue"],
        "waiting"
    );
    assert_eq!(attr(s, "busfactory.cli.attempt").unwrap()["intValue"], "3");
    assert_eq!(
        attr(s, "busfactory.cli.needs_person").unwrap()["boolValue"],
        true
    );
    assert_eq!(
        attr(s, "busfactory.cli.stalled").unwrap()["boolValue"],
        true
    );
    assert_eq!(attr(s, "busfactory.complete").unwrap()["boolValue"], false);
}

#[test]
fn an_ended_cli_has_an_end_and_a_status() {
    let mut done = row(
        1,
        CliState::Ended {
            end: CliEnd::Exited { code: 0 },
        },
    );
    done.ended_ms = Some(1_800_000_005_000);
    let mut crashed = row(
        2,
        CliState::Ended {
            end: CliEnd::Signalled { signal: 9 },
        },
    );
    crashed.ended_ms = Some(1_800_000_007_000);
    let mut stopped = row(
        3,
        CliState::Ended {
            end: CliEnd::Stopped,
        },
    );
    stopped.ended_ms = Some(1_800_000_001_000);
    let body = to_otlp(JOURNEY, "fix", &[done, crashed, stopped], &Redactor::new());
    let all = spans(&body);
    let (a, b, c) = (
        of_stop(&all, "stop-1"),
        of_stop(&all, "stop-2"),
        of_stop(&all, "stop-3"),
    );
    assert_eq!(a["startTimeUnixNano"], "1800000000000000000");
    assert_eq!(a["endTimeUnixNano"], "1800000005000000000");
    assert_eq!(a["status"]["code"], 1);
    assert_eq!(b["status"]["code"], 2);
    assert_eq!(c["status"]["code"], 0);
    assert!(attr(a, "busfactory.complete").is_none());
}

#[test]
fn a_failure_is_redacted_and_no_prompt_or_screen_field_exists() {
    let mut failed = row(1, CliState::Idle);
    failed.failure = Some("rate_limit sk-secret-123".to_owned());
    let redactor = Redactor::new();
    redactor.register(&AccountName("acct".into()), "sk-secret-123");
    let body = to_otlp(JOURNEY, "fix", &[failed], &redactor);
    let text = body.to_string();
    assert!(!text.contains("sk-secret-123"));
    assert!(text.contains("rate_limit"));
    for banned in ["prompt", "screen", "token\""] {
        assert!(
            !text.contains(&format!("busfactory.cli.{banned}")),
            "{banned}"
        );
    }
}
