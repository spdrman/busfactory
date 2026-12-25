use std::collections::BTreeMap;

use busfactory_depot_core::{ErrorCode, PassengerRequest};

fn request(extra: &[(&str, &str)], env: &[(&str, &str)]) -> PassengerRequest {
    let mut request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["npx", "playwright", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    request.extra_luggage = extra
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    request.env = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<BTreeMap<_, _>>();
    request
}

fn digest() -> String {
    "a".repeat(64)
}

#[test]
fn j588_a_request_without_extras_serialises_as_before() {
    let json = serde_json::to_value(request(&[], &[])).unwrap();
    assert!(json.get("extra_luggage").is_none());
    let back: PassengerRequest = serde_json::from_value(json).unwrap();
    assert!(back.extra_luggage.is_empty());
}

#[test]
fn j588_extras_named_by_a_plain_variable_with_a_digest_pass() {
    let d = digest();
    request(&[("APP_DIR", &d), ("_DOCS2", &d)], &[])
        .check()
        .unwrap();
}

#[test]
fn j588_an_extra_name_that_cannot_be_a_variable_is_refused() {
    let d = digest();
    for name in ["", "app-dir", "1APP", "A B", "A=B", "DEPOT_APP", "APP\0"] {
        let refused = request(&[(name, &d)], &[]).check().unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidArgument, "{name:?}");
    }
}

#[test]
fn j588_an_extra_that_is_not_a_digest_is_refused() {
    let refused = request(&[("APP_DIR", "nope")], &[]).check().unwrap_err();
    assert_eq!(refused.code, ErrorCode::LuggageInvalid);
}

#[test]
fn j588_an_extra_name_that_is_also_an_env_variable_is_refused() {
    let d = digest();
    let refused = request(&[("APP_DIR", &d)], &[("APP_DIR", "/elsewhere")])
        .check()
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

#[test]
fn j588_at_most_eight_extras() {
    let d = digest();
    let names: Vec<String> = (0..9).map(|i| format!("TREE_{i}")).collect();
    let nine: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), d.as_str())).collect();
    assert!(request(&nine[..8], &[]).check().is_ok());
    let refused = request(&nine, &[]).check().unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}
