use busfactory_depot_core::{ErrorCode, PassengerRequest};
use serde_json::json;

fn request(extra: serde_json::Value) -> PassengerRequest {
    let mut wanted = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    });
    for (k, v) in extra.as_object().unwrap() {
        wanted[k] = v.clone();
    }
    serde_json::from_value(wanted).unwrap()
}

#[test]
fn an_unset_queue_leaves_no_key_in_the_request_965() {
    let body = serde_json::to_value(request(json!({}))).unwrap();
    assert!(body.get("queue").is_none(), "{body}");
}

#[test]
fn a_queue_name_that_is_not_a_plain_name_is_refused_965() {
    let e = request(json!({"queue": "Bad Name"})).check().unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    assert!(e.message.contains("queue"), "{}", e.message);
    assert!(request(json!({"queue": "bench"})).check().is_ok());
}
