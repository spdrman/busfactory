use busfactory_devq_core::{ErrorCode, JobRequest};
use serde_json::{json, Value};

fn body(extra: Value) -> Value {
    let mut base = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    });
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

fn verdict(extra: Value) -> Option<ErrorCode> {
    let request: JobRequest = serde_json::from_value(body(extra)).unwrap();
    request.check().err().map(|e| e.code)
}

#[test]
fn a_request_without_a_key_serialises_as_before_697() {
    let request: JobRequest = serde_json::from_value(body(json!({}))).unwrap();
    let json = serde_json::to_value(&request).unwrap();
    for field in ["cache_key", "pr", "repo"] {
        assert!(json.get(field).is_none(), "{field}");
    }
    let back: JobRequest = serde_json::from_value(json).unwrap();
    back.check().unwrap();
}

#[test]
fn a_cache_key_survives_a_round_trip_697() {
    let request: JobRequest =
        serde_json::from_value(body(json!({"cache_key": "feature-x"}))).unwrap();
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["cache_key"], "feature-x");
    let back: JobRequest = serde_json::from_value(json).unwrap();
    assert_eq!(back, request);
}

#[test]
fn a_plain_name_up_to_64_characters_is_a_key_697() {
    for key in ["a", "pr-12", "feature.x_y-z", &"a".repeat(64)] {
        assert_eq!(verdict(json!({"cache_key": key})), None, "{key:?}");
    }
}

#[test]
fn a_key_that_is_not_a_plain_name_is_refused_697() {
    for key in ["", "Feature", "a b", "-a", "a/b", "a\u{0}", &"a".repeat(65)] {
        assert_eq!(
            verdict(json!({"cache_key": key})),
            Some(ErrorCode::InvalidArgument),
            "{key:?}"
        );
    }
}

#[test]
fn a_pr_number_needs_the_matching_key_697() {
    assert_eq!(verdict(json!({"cache_key": "pr-12", "pr": 12})), None);
    for extra in [
        json!({"cache_key": "pr-13", "pr": 12}),
        json!({"pr": 12}),
        json!({"cache_key": "pr-0", "pr": 0}),
    ] {
        assert_eq!(
            verdict(extra.clone()),
            Some(ErrorCode::InvalidArgument),
            "{extra}"
        );
    }
}

#[test]
fn a_repo_slug_goes_with_a_pr_and_is_owner_slash_name_697() {
    assert_eq!(
        verdict(json!({"cache_key": "pr-12", "pr": 12, "repo": "spdrman/busfactory"})),
        None
    );
    for repo in ["busfactory", "a/b/c", "/b", "a/", "a b/c", ""] {
        assert_eq!(
            verdict(json!({"cache_key": "pr-12", "pr": 12, "repo": repo})),
            Some(ErrorCode::InvalidArgument),
            "{repo:?}"
        );
    }
    assert_eq!(
        verdict(json!({"cache_key": "feature-x", "repo": "spdrman/busfactory"})),
        Some(ErrorCode::InvalidArgument)
    );
}

#[test]
fn a_reset_needs_a_key_and_is_left_out_when_not_asked_697() {
    assert_eq!(
        verdict(json!({"cache_key": "feature-x", "cache_reset": true})),
        None
    );
    assert_eq!(
        verdict(json!({"cache_reset": true})),
        Some(ErrorCode::InvalidArgument)
    );
    let request: JobRequest =
        serde_json::from_value(body(json!({"cache_key": "feature-x"}))).unwrap();
    assert!(serde_json::to_value(&request)
        .unwrap()
        .get("cache_reset")
        .is_none());
}
