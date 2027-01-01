use busfactory_depot_core::api::{BusUse, BusesResponse, FleetStatus, ListPage, QueueHead};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::report::{FinalReport, PassengerManifest};
use busfactory_depot_core::slow_pass::SlowPass;
use busfactory_depot_core::{ErrorCode, PassengerStatus};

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

#[test]
fn answers_with_the_driver_field_and_fields_from_later_builds_still_read_and_old_ones_stay_unchanged(
) {
    let mut buses =
        serde_json::from_str::<serde_json::Value>(&golden("buses_response.json")).unwrap();
    buses["buses"][0]["driver"] = "swarm".into();
    buses["buses"][0]["from_a_later_build"] = 1.into();
    buses["from_a_later_build"] = 1.into();
    let read: BusesResponse = serde_json::from_value(buses).unwrap();
    assert_eq!(read.buses[0].driver.as_deref(), Some("swarm"));
    let mut without = read.clone();
    without.buses[0].driver = None;
    let json = serde_json::to_value(&without).unwrap();
    assert!(json["buses"][0].get("driver").is_none());

    let status = serde_json::json!({
        "id": "n1", "hostname": "mars",
        "capacity": {"nano_cpus": 1, "memory_bytes": 1},
        "reserved": null, "binds_first": null,
        "driver": "swarm", "from_a_later_build": true
    });
    let bus: BusUse = serde_json::from_value(status).unwrap();
    assert_eq!(bus.driver.as_deref(), Some("swarm"));
    let mut fleet = serde_json::to_value(FleetStatus::default()).unwrap();
    fleet["from_a_later_build"] = 1.into();
    assert!(serde_json::from_value::<FleetStatus>(fleet).is_ok());

    let slow: SlowPass = serde_json::from_value(serde_json::json!({
        "duration_ms": 3, "driver": "swarm", "backend_calls": 4, "from_a_later_build": 1
    }))
    .unwrap();
    assert_eq!(slow.backend_calls, 4);
    let older: SlowPass = serde_json::from_value(serde_json::json!({"duration_ms": 3})).unwrap();
    assert_eq!((older.driver, older.backend_calls), (None, 0));
}

#[test]
fn the_target_text_is_read_by_a_client_with_or_without_it_and_never_enters_the_stored_request_1034()
{
    let old: PassengerStatus = serde_json::from_str(&golden("passenger_status.json")).unwrap();
    assert_eq!(old.target, None);
    let mut status = serde_json::to_value(&old).unwrap();
    assert!(status.get("target").is_none());
    status["target"] = "label bench, arm64 (1 bus)".into();
    status["from_a_later_build"] = 1.into();
    let read: PassengerStatus = serde_json::from_value(status).unwrap();
    assert_eq!(read.target.as_deref(), Some("label bench, arm64 (1 bus)"));
    let written = serde_json::to_value(&read).unwrap();
    assert!(written["request"].get("target").is_none());
    assert_eq!(
        serde_json::from_value::<busfactory_depot_core::PassengerRequest>(
            written["request"].clone()
        )
        .unwrap(),
        old.request
    );

    let mut page = serde_json::from_str::<serde_json::Value>(&golden("list_page.json")).unwrap();
    assert!(serde_json::from_value::<ListPage>(page.clone())
        .unwrap()
        .passengers[0]
        .target
        .is_none());
    page["passengers"][0]["target"] = "any".into();
    let page: ListPage = serde_json::from_value(page).unwrap();
    assert_eq!(page.passengers[0].target.as_deref(), Some("any"));

    let head = serde_json::json!({
        "ticket_id": "019a0000-0000-7000-8000-000000000001",
        "profile": "pw",
        "waited_ms": 1,
    });
    let without: QueueHead = serde_json::from_value(head.clone()).unwrap();
    assert_eq!(without.target, None);
    assert_eq!(serde_json::to_value(&without).unwrap(), head);
    let mut with = head;
    with["target"] = "arm64 (2 buses)".into();
    with["from_a_later_build"] = 1.into();
    let read: QueueHead = serde_json::from_value(with).unwrap();
    assert_eq!(read.target.as_deref(), Some("arm64 (2 buses)"));
}
