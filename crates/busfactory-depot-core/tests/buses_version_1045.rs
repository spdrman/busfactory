use busfactory_depot_core::api::BusesResponse;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Rc1Buses {
    buses: Vec<serde_json::Value>,
    observed_at_ms: u64,
    backend_healthy: bool,
    backend_error: Option<String>,
    gone: Vec<serde_json::Value>,
    fleet_now: serde_json::Value,
    fleet_peak_24h: serde_json::Value,
}

#[test]
fn a_reply_without_the_version_still_parses_in_a_strict_rc1_reader_1045() {
    let json = serde_json::to_value(BusesResponse::default()).unwrap();
    assert!(json.get("coordinator_version").is_none(), "{json}");
    let read: Rc1Buses = serde_json::from_value(json).unwrap();
    assert!(read.buses.is_empty() && read.gone.is_empty());
    assert_eq!(read.observed_at_ms, 0);
    assert!(!read.backend_healthy);
    assert!(read.backend_error.is_none());
    assert!(read.fleet_now.is_object() && read.fleet_peak_24h.is_object());
}

#[test]
fn a_new_reply_parses_without_the_field_as_none_1045() {
    let mut json = serde_json::to_value(BusesResponse::default()).unwrap();
    json.as_object_mut().unwrap().remove("coordinator_version");
    let read: BusesResponse = serde_json::from_value(json).unwrap();
    assert_eq!(read.coordinator_version, None);
}

#[test]
fn the_version_round_trips_1045() {
    let sent = BusesResponse {
        coordinator_version: Some("0.4.4-rc3".into()),
        ..BusesResponse::default()
    };
    let text = serde_json::to_string(&sent).unwrap();
    let read: BusesResponse = serde_json::from_str(&text).unwrap();
    assert_eq!(read.coordinator_version.as_deref(), Some("0.4.4-rc3"));
}
