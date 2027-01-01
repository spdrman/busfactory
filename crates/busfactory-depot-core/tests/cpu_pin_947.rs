use busfactory_depot_core::bus::BusInfo;
use busfactory_depot_core::{PassengerRequest, ResourceRequest};

const GIB: u64 = 1 << 30;

fn bus(id: &str, model: Option<&str>) -> BusInfo {
    let mut bus = serde_json::json!({
        "id": id,
        "hostname": id,
        "platform": {"arch": "arm64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 12 * GIB},
        "reserved": null,
        "observed_at_ms": 0,
    });
    if let Some(model) = model {
        bus["hardware"] = serde_json::json!({"cpu": {"model": model, "cores": 8, "threads": 8}});
    }
    serde_json::from_value(bus).unwrap()
}

fn small() -> ResourceRequest {
    ResourceRequest {
        nano_cpus: 1_000_000_000,
        memory_bytes: GIB,
    }
}

fn holds(bus: &BusInfo, label: &str) -> bool {
    bus.could_hold(&small(), bus.platform, &[label.into()], 0)
}

fn request(requires: &[&str]) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "bench"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
        "requires": requires,
    }))
    .unwrap()
}

#[test]
fn a_cpu_label_matches_the_model_the_bus_reports_ignoring_case_and_spacing_947() {
    let m2 = bus("mercury", Some("Apple M2 Pro"));
    assert!(holds(&m2, "cpu:apple-m2"));
    assert!(holds(&m2, "cpu:m2-pro"));
    assert!(holds(&m2, "cpu:apple"));
}

#[test]
fn a_cpu_label_the_model_does_not_contain_is_not_held_947() {
    let xeon = bus("mars", Some("Intel(R) Xeon(R) Gold 6130"));
    assert!(!holds(&xeon, "cpu:apple"));
    assert!(holds(&xeon, "cpu:xeon-r-gold"));
}

#[test]
fn a_bus_that_reports_no_cpu_model_never_satisfies_a_cpu_label_947() {
    let silent = bus("nas", None);
    assert!(!holds(&silent, "cpu:apple"));
    assert!(!holds(&silent, "cpu:x"));
}

#[test]
fn a_bus_label_names_one_bus_by_id_or_hostname_947() {
    let mercury = bus("mercury", Some("Apple M2 Pro"));
    let mars = bus("mars", Some("Intel(R) Xeon(R) Gold 6130"));
    assert!(holds(&mercury, "bus:mercury"));
    assert!(!holds(&mars, "bus:mercury"));
    assert!(holds(&mars, "bus:mars"));
}

#[test]
fn a_request_may_carry_cpu_and_bus_labels_947() {
    request(&["cpu:apple-m2", "bus:mercury"]).check().unwrap();
}

#[test]
fn an_empty_cpu_or_bus_label_is_refused_947() {
    for label in ["cpu:", "bus:", "cpu:Apple M2", "bus:Mercury"] {
        let e = request(&[label]).check().unwrap_err();
        assert!(e.message.contains(label), "{label}: {}", e.message);
    }
}

#[test]
fn a_cpu_label_stays_a_plain_label_for_the_bus_that_declares_none_947() {
    let m2 = bus("mercury", Some("Apple M2 Pro"));
    assert!(!holds(&m2, "gpu"));
    assert!(m2.carries("cpu:apple"));
    assert!(!m2.carries("cpu:xeon"));
}
