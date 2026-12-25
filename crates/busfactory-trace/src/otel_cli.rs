use busfactory_core::live::CliTelemetry;
use busfactory_core::redact::Redactor;
use serde_json::Value;
use uuid::Uuid;

pub fn to_otlp(journey: Uuid, route: &str, rows: &[CliTelemetry], redactor: &Redactor) -> Value {
    let _ = (journey, route, rows, redactor);
    todo!()
}
