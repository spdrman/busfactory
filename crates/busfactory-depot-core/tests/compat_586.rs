use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::report::{FinalReport, PassengerManifest};
use busfactory_depot_core::ErrorCode;

fn golden(name: &str) -> String {
    std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(name),
    )
    .unwrap()
}

#[test]
fn a_manifest_from_a_coordinator_without_the_new_fields_gets_the_default_report_retry() {
    let manifest: PassengerManifest =
        serde_json::from_str(&golden("runner_manifest.json")).unwrap();
    let value = serde_json::to_value(&manifest).unwrap();
    assert_eq!(value["report_retry_seconds"], 1800);
}

#[test]
fn a_report_from_a_runner_without_the_new_fields_still_reads() {
    let report: FinalReport = serde_json::from_str(&golden("final_report.json")).unwrap();
    assert_eq!(report.ticket_id.to_string().len(), 36);
}

#[test]
fn the_report_knobs_default_to_thirty_minutes_and_six_hours() {
    let limits = serde_json::to_value(DepotConfig::default().limits).unwrap();
    assert_eq!(limits["report_retry_seconds"], 1800);
    assert_eq!(limits["report_grace_seconds"], 21_600);
}

#[test]
fn the_report_knobs_are_checked() {
    for text in [
        "[limits]\nreport_retry_seconds = 0",
        "[limits]\nreport_grace_seconds = 0",
        "[limits]\nreport_retry_seconds = 7200\nreport_grace_seconds = 600",
    ] {
        let e = DepotConfig::parse(text).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidConfig, "{text}");
        assert!(e.message.contains("report_"), "{text}: {e}");
    }
    let ok = DepotConfig::parse("[limits]\nreport_retry_seconds = 60\nreport_grace_seconds = 600");
    assert!(ok.is_ok(), "{ok:?}");
}
