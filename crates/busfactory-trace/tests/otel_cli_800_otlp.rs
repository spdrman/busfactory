use std::collections::BTreeSet;

use busfactory_core::live::{CliEnd, CliState, CliTelemetry, Usage, Wait};
use busfactory_core::redact::Redactor;
use busfactory_trace::otel_cli::to_otlp;
use serde_json::Value;
use uuid::Uuid;

const JOURNEY: Uuid = Uuid::from_u128(0x8001);
const SENT: [&str; 25] = [
    "service.name",
    "busfactory.redaction_version",
    "busfactory.journey_id",
    "busfactory.route",
    "busfactory.cli.id",
    "busfactory.stop",
    "busfactory.cli.attempt",
    "busfactory.cli.state",
    "busfactory.cli.needs_person",
    "busfactory.cli.stalled",
    "busfactory.cli.wait",
    "busfactory.cli.end",
    "busfactory.cli.end_code",
    "busfactory.cli.failure",
    "busfactory.complete",
    "busfactory.usage.input_tokens",
    "busfactory.usage.input_tokens.quality",
    "busfactory.usage.output_tokens",
    "busfactory.usage.output_tokens.quality",
    "busfactory.usage.cache_read_tokens",
    "busfactory.usage.cache_read_tokens.quality",
    "busfactory.usage.cache_write_tokens",
    "busfactory.usage.cache_write_tokens.quality",
    "busfactory.usage.cost_usd",
    "busfactory.usage.cost_usd.quality",
];

fn row(cli: u128, state: CliState) -> CliTelemetry {
    CliTelemetry {
        journey: JOURNEY,
        route: "fix".to_owned(),
        cli: Uuid::from_u128(cli),
        stop: format!("stop-{cli}"),
        attempt: 1,
        account: "~/.claude-planted-account".to_owned(),
        state,
        needs_person: false,
        started_ms: 1_800_000_000_000,
        ended_ms: None,
        in_state_ms: 0,
        stop_ms: 0,
        usage: Some(Usage {
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 30,
            cache_write_tokens: 40,
            estimated_cost_usd: Some(0.5),
        }),
        stalled: false,
        failure: None,
    }
}

fn keys(body: &Value, into: &mut BTreeSet<String>) {
    match body {
        Value::Object(map) => {
            if let (Some(Value::String(k)), true) = (map.get("key"), map.contains_key("value")) {
                into.insert(k.clone());
            }
            map.values().for_each(|v| keys(v, into));
        }
        Value::Array(items) => items.iter().for_each(|v| keys(v, into)),
        _ => {}
    }
}

fn failure_sent(failure: &str) -> String {
    let mut r = row(1, CliState::Idle);
    r.failure = Some(failure.to_owned());
    let body = to_otlp(JOURNEY, "fix", &[r], &Redactor::new());
    let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap();
    spans[1]["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["key"] == "busfactory.cli.failure")
        .map(|a| a["value"]["stringValue"].as_str().unwrap().to_owned())
        .unwrap()
}

#[test]
fn every_key_that_goes_out_is_in_the_documented_list_and_the_list_is_in_the_docs() {
    let rows = [
        row(1, CliState::Starting),
        row(
            2,
            CliState::Waiting {
                wait: Wait::Question,
            },
        ),
        row(
            3,
            CliState::Ended {
                end: CliEnd::Exited { code: 7 },
            },
        ),
        row(
            4,
            CliState::Ended {
                end: CliEnd::Signalled { signal: 9 },
            },
        ),
        {
            let mut r = row(5, CliState::Idle);
            r.failure = Some("rate_limit".to_owned());
            r.ended_ms = Some(1_800_000_001_000);
            r
        },
    ];
    let body = to_otlp(JOURNEY, "fix", &rows, &Redactor::new());
    let mut sent = BTreeSet::new();
    keys(&body, &mut sent);
    assert!(sent.len() > 15, "{sent:?}");
    let allowed: BTreeSet<&str> = SENT.into_iter().collect();
    for key in &sent {
        assert!(
            allowed.contains(key.as_str()),
            "{key} is sent but not a documented field"
        );
    }
    let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/OTEL.md"))
        .unwrap();
    for key in &sent {
        assert!(
            docs.contains(&format!("`{key}`")),
            "docs/OTEL.md does not list {key}"
        );
    }
}

#[test]
fn the_account_the_prompt_and_the_screen_are_not_in_the_body() {
    let body = to_otlp(
        JOURNEY,
        "fix",
        &[row(1, CliState::Working)],
        &Redactor::new(),
    )
    .to_string();
    assert!(!body.contains("planted-account"), "{body}");
    assert!(!body.contains("account"), "{body}");
}

#[test]
fn a_failure_keeps_its_label_but_loses_paths_control_characters_and_length() {
    let sent = failure_sent(
        "rate_limit while reading /Users/someone/secret-project/src/main.rs and C:\\work\\x",
    );
    assert!(sent.contains("rate_limit"), "{sent}");
    assert!(
        !sent.contains("/Users") && !sent.contains("secret-project") && !sent.contains("C:"),
        "{sent}"
    );

    let sent = failure_sent("line one\nline two \u{1b}[2J\u{7}");
    assert!(!sent.chars().any(char::is_control), "{sent:?}");

    let sent = failure_sent("rate\u{202e}_li\u{2066}mit\u{e0041}\u{200b} now");
    assert_eq!(sent, "rate_limit now");

    let sent = failure_sent(&"word ".repeat(500));
    assert!(sent.chars().count() <= 160, "{}", sent.chars().count());
}

#[test]
fn a_failure_with_a_registered_secret_is_still_redacted_after_the_cut() {
    let redactor = Redactor::new();
    redactor.register(
        &busfactory_core::ids::AccountName("acct".into()),
        "sk-planted-secret-123",
    );
    let mut r = row(1, CliState::Idle);
    r.failure = Some("rate_limit sk-planted-secret-123".to_owned());
    let body = to_otlp(JOURNEY, "fix", &[r], &redactor).to_string();
    assert!(!body.contains("sk-planted-secret-123"));
}
