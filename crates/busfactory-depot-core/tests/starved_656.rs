use busfactory_depot_core::config::Limits;
use busfactory_depot_core::report::{FinalReport, PassengerManifest, Termination};

#[test]
fn the_default_limit_is_fifteen_minutes() {
    assert_eq!(Limits::default().max_memory_stall_minutes, 15);
}

#[test]
fn the_limit_is_a_config_key() {
    let limits: Limits = toml::from_str("max_memory_stall_minutes = 3").unwrap();
    assert_eq!(limits.max_memory_stall_minutes, 3);
}

#[test]
fn the_termination_travels_as_memory_starved() {
    assert_eq!(
        serde_json::to_string(&Termination::MemoryStarved).unwrap(),
        "\"memory_starved\""
    );
}

#[test]
fn an_old_report_and_an_old_manifest_still_parse() {
    let report = include_str!("golden/final_report.json");
    let parsed: FinalReport = serde_json::from_str(report).unwrap();
    assert_eq!(
        (parsed.memory_stall_percent, parsed.refault_bytes),
        (None, None)
    );
    let manifest: PassengerManifest =
        serde_json::from_str(include_str!("golden/runner_manifest.json")).unwrap();
    assert_eq!(manifest.max_memory_stall_seconds, None);
}
