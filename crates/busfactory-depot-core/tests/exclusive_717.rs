use busfactory_depot_core::bus::BusInfo;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::ResourceRequest;

const GIB: u64 = 1 << 30;

fn config(text: &str) -> Result<DepotConfig, String> {
    DepotConfig::parse(text).map_err(|e| e.message)
}

fn bus(exclusive: &[&str]) -> BusInfo {
    serde_json::from_value(serde_json::json!({
        "id": "colima",
        "hostname": "colima",
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 12 * GIB},
        "reserved": null,
        "observed_at_ms": 0,
        "labels": ["bench"],
        "exclusive": exclusive,
    }))
    .unwrap()
}

fn small() -> ResourceRequest {
    ResourceRequest {
        nano_cpus: 1_000_000_000,
        memory_bytes: GIB,
    }
}

#[test]
fn a_bus_can_say_it_takes_only_passengers_that_require_its_label() {
    let c = config("[buses.colima]\nlabels = [\"bench\"]\nexclusive = [\"bench\"]\n").unwrap();
    let bus = serde_json::to_value(&c.buses["colima"]).unwrap();
    assert_eq!(bus["exclusive"], serde_json::json!(["bench"]), "{bus}");
}

#[test]
fn an_exclusive_label_the_bus_does_not_carry_fails_at_load() {
    let e = config("[buses.colima]\nlabels = [\"gpu\"]\nexclusive = [\"bench\"]\n").unwrap_err();
    assert!(e.contains("buses.colima"), "{e}");
    assert!(e.contains("is not one of its labels"), "{e}");
}

#[test]
fn a_bus_that_takes_only_bench_passengers_cannot_hold_a_passenger_that_does_not_require_bench() {
    let w = bus(&["bench"]);
    assert!(!w.could_hold(&small(), Default::default(), &[], 0));
    assert!(!w.could_fit(&small(), Default::default(), &["gpu".into()], 0));
}

#[test]
fn a_bus_that_takes_only_bench_passengers_holds_one_that_requires_bench() {
    let w = bus(&["bench"]);
    assert!(w.could_hold(&small(), Default::default(), &["bench".into()], 0));
}

#[test]
fn a_bus_observation_without_the_field_still_parses_and_takes_any_passenger() {
    let w = bus(&[]);
    assert!(w.could_hold(&small(), Default::default(), &[], 0));
    let json = serde_json::to_value(&w).unwrap();
    assert!(json.get("exclusive").is_none(), "{json}");
}
