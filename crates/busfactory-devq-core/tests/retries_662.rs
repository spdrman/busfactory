use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::{ErrorCode, JobRequest};

const BEFORE_662: [&str; 15] = [
    "agent",
    "argv",
    "artifacts",
    "cwd",
    "env",
    "execution_timeout_seconds",
    "idempotency_key",
    "image",
    "pids_limit",
    "platform",
    "profile",
    "project",
    "queue_timeout_seconds",
    "resources",
    "snapshot",
];

fn request(retries: u32) -> JobRequest {
    let mut request: JobRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    request.retries = retries;
    request
}

#[test]
fn a_request_without_retries_has_the_body_it_had_before_662() {
    let json = serde_json::to_value(request(0)).unwrap();
    let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, BEFORE_662);
}

#[test]
fn a_request_with_retries_carries_them_and_reads_back_662() {
    let json = serde_json::to_value(request(2)).unwrap();
    assert_eq!(json["retries"], 2);
    let back: JobRequest = serde_json::from_value(json).unwrap();
    assert_eq!(back.retries, 2);
}

#[test]
fn a_request_from_before_662_reads_with_no_retries() {
    let old = serde_json::to_value(request(0)).unwrap();
    let back: JobRequest = serde_json::from_value(old).unwrap();
    assert_eq!((back.retries, back.retry_timed_out), (0, false));
}

#[test]
fn the_retry_knobs_have_their_defaults_and_a_ceiling_of_five_662() {
    let limits = DevqConfig::default().limits;
    assert_eq!((limits.max_auto_retries, limits.max_auto_retries_per_hour), (2, 20));
    assert!(DevqConfig::parse("[limits]\nmax_auto_retries = 5").is_ok());
    let e = DevqConfig::parse("[limits]\nmax_auto_retries = 6").unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidConfig);
    assert!(e.message.contains("max_auto_retries"), "{e}");
}

#[test]
fn retry_on_timed_out_needs_retries_662() {
    let mut r = request(0);
    r.retry_timed_out = true;
    assert_eq!(r.check().unwrap_err().code, ErrorCode::InvalidArgument);
    r.retries = 1;
    assert!(r.check().is_ok());
}
