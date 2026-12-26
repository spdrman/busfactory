use busfactory_core::live::{CliEnd, CliState, CliTelemetry, Wait};
use busfactory_core::redact::Redactor;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::otel::{hex, span_id};
use crate::REDACTION_VERSION;

const TOKEN_NAMES: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
];

fn failure_label(failure: &str) -> String {
    failure
        .split_whitespace()
        .map(|word| {
            if word.contains(['/', '\\']) {
                "<path>".to_owned()
            } else {
                word.chars()
                    .filter(|c| !busfactory_core::shown::is_hidden(*c))
                    .collect()
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

pub fn to_otlp(journey: Uuid, route: &str, rows: &[CliTelemetry], redactor: &Redactor) -> Value {
    let attr = |key: &str, value: Value| {
        let mut value = value;
        redactor.redact_json(&mut value);
        let any = match &value {
            Value::String(s) => json!({ "stringValue": s }),
            Value::Bool(b) => json!({ "boolValue": b }),
            Value::Number(n) if n.is_i64() || n.is_u64() => json!({ "intValue": n.to_string() }),
            Value::Number(n) => json!({ "doubleValue": n }),
            other => json!({ "stringValue": other.to_string() }),
        };
        json!({ "key": key, "value": any })
    };
    let nanos = |ms: u64| (ms * 1_000_000).to_string();
    let run_span = span_id(journey, "run", &[]);
    let begin = rows.iter().map(|r| r.started_ms).min().unwrap_or(0);
    let finish = rows
        .iter()
        .map(|r| r.ended_ms.unwrap_or(r.started_ms))
        .max()
        .unwrap_or(begin);
    let mut spans = vec![json!({
        "traceId": hex(journey.as_bytes()),
        "spanId": hex(&run_span),
        "name": "busfactory.route.run",
        "kind": 1,
        "startTimeUnixNano": nanos(begin),
        "endTimeUnixNano": nanos(finish),
        "attributes": [
            attr("busfactory.journey_id", json!(journey.to_string())),
            attr("busfactory.route", json!(route)),
        ],
        "events": [],
        "status": { "code": 0 },
    })];
    for row in rows {
        let (state, wait) = match &row.state {
            CliState::Starting => ("starting", None),
            CliState::Idle => ("idle", None),
            CliState::Working => ("working", None),
            CliState::Waiting { wait } => (
                "waiting",
                Some(match wait {
                    Wait::Startup => "startup",
                    Wait::Permission { .. } => "permission",
                    Wait::Question => "question",
                }),
            ),
            CliState::Ended { .. } => ("ended", None),
        };
        let mut attrs = vec![
            attr("busfactory.cli.id", json!(row.cli.to_string())),
            attr("busfactory.stop", json!(row.stop)),
            attr("busfactory.cli.attempt", json!(row.attempt)),
            attr("busfactory.cli.state", json!(state)),
            attr("busfactory.cli.needs_person", json!(row.needs_person)),
            attr("busfactory.cli.stalled", json!(row.stalled)),
        ];
        if let Some(wait) = wait {
            attrs.push(attr("busfactory.cli.wait", json!(wait)));
        }
        if let CliState::Ended { end } = &row.state {
            let (name, code) = match end {
                CliEnd::Exited { code } => ("exited", Some(*code)),
                CliEnd::Signalled { signal } => ("signalled", Some(*signal)),
                CliEnd::Stopped => ("stopped", None),
                CliEnd::Lost => ("lost", None),
            };
            attrs.push(attr("busfactory.cli.end", json!(name)));
            if let Some(code) = code {
                attrs.push(attr("busfactory.cli.end_code", json!(code)));
            }
        }
        if let Some(failure) = &row.failure {
            attrs.push(attr(
                "busfactory.cli.failure",
                json!(failure_label(failure)),
            ));
        }
        for (name, value) in TOKEN_NAMES.iter().zip(
            row.usage
                .as_ref()
                .map(|u| {
                    [
                        u.input_tokens,
                        u.output_tokens,
                        u.cache_read_tokens,
                        u.cache_write_tokens,
                    ]
                })
                .map_or([None; 4], |v| v.map(Some)),
        ) {
            let key = format!("busfactory.usage.{name}");
            let quality = if value.is_some() {
                "derived"
            } else {
                "unknown"
            };
            if let Some(value) = value {
                attrs.push(attr(&key, json!(value)));
            }
            attrs.push(attr(&format!("{key}.quality"), json!(quality)));
        }
        let cost = row.usage.as_ref().and_then(|u| u.estimated_cost_usd);
        if let Some(cost) = cost {
            attrs.push(attr("busfactory.usage.cost_usd", json!(cost)));
        }
        let quality = if cost.is_some() {
            "estimated"
        } else {
            "unknown"
        };
        attrs.push(attr("busfactory.usage.cost_usd.quality", json!(quality)));
        if row.ended_ms.is_none() {
            attrs.push(attr("busfactory.complete", json!(false)));
        }
        let status = match &row.state {
            CliState::Ended {
                end: CliEnd::Exited { code: 0 },
            } => 1,
            CliState::Ended {
                end: CliEnd::Exited { .. } | CliEnd::Signalled { .. },
            } => 2,
            _ => 0,
        };
        spans.push(json!({
            "traceId": hex(journey.as_bytes()),
            "spanId": hex(&span_id(journey, "cli", &[&row.cli.to_string()])),
            "parentSpanId": hex(&run_span),
            "name": "busfactory.cli",
            "kind": 1,
            "startTimeUnixNano": nanos(row.started_ms),
            "endTimeUnixNano": nanos(row.ended_ms.unwrap_or(row.started_ms)),
            "attributes": attrs,
            "events": [],
            "status": { "code": status },
        }));
    }
    json!({ "resourceSpans": [{
        "resource": { "attributes": [
            attr("service.name", json!("busfactory")),
            attr("busfactory.redaction_version", json!(REDACTION_VERSION)),
        ] },
        "scopeSpans": [{ "scope": { "name": "busfactory-trace" }, "spans": spans }],
    }]})
}
