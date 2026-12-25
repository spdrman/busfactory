use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::PassengerRequest;

fn spec(profile: Option<&str>, gpus: u32) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["true".into()],
        profile: profile.map(Into::into),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        gpus,
        ..PassengerSpec::default()
    }
}

fn with_profile(gpus: u32) -> DepotConfig {
    DepotConfig::parse(&format!(
        "[profiles.e2e-gpu]\ncpu = 4\nmemory = \"8GiB\"\nexecution_timeout_seconds = 60\ngpus = {gpus}\n"
    ))
    .unwrap()
}

#[test]
fn a_request_without_gpus_leaves_the_field_out() {
    let request = DepotConfig::default().request(spec(None, 0)).unwrap();
    let json = serde_json::to_value(&request).unwrap();
    assert!(json.get("gpus").is_none(), "{json}");
}

#[test]
fn a_request_from_an_older_client_still_parses_with_no_gpus() {
    let request = DepotConfig::default().request(spec(None, 0)).unwrap();
    let json = serde_json::to_value(&request).unwrap();
    let back: PassengerRequest = serde_json::from_value(json).unwrap();
    assert_eq!(back.gpus, 0);
}

#[test]
fn the_flag_sets_the_count() {
    let request = DepotConfig::default().request(spec(None, 2)).unwrap();
    assert_eq!(request.gpus, 2);
    assert_eq!(serde_json::to_value(&request).unwrap()["gpus"], 2);
}

#[test]
fn a_profile_can_carry_the_count() {
    let request = with_profile(1).request(spec(Some("e2e-gpu"), 0)).unwrap();
    assert_eq!(request.gpus, 1);
}

#[test]
fn the_flag_can_ask_for_more_than_the_profile() {
    let request = with_profile(1).request(spec(Some("e2e-gpu"), 2)).unwrap();
    assert_eq!(request.gpus, 2);
}

#[test]
fn a_request_for_more_gpus_than_any_bus_could_hold_is_refused() {
    let e = DepotConfig::default().request(spec(None, 9)).unwrap_err();
    assert!(e.message.contains("gpus"), "{}", e.message);
}

#[test]
fn bus_gpus_come_from_the_fleet_config() {
    let c = DepotConfig::parse("[buses.mars]\ngpus = 2\n").unwrap();
    assert_eq!(c.buses["mars"].gpus, 2);
}
