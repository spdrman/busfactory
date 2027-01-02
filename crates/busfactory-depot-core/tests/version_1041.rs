use busfactory_depot_core::api::{version_line, FleetStatus, CLIENT_VERSION};

#[derive(serde::Deserialize)]
struct Rc1FleetStatus {
    queue_wait_ms_hour: busfactory_depot_core::api::Spread,
    cancelled_before_start_day: u32,
}

#[test]
fn the_same_build_prints_one_version_twice_1041() {
    assert_eq!(
        version_line("0.4.4-rc3", "0.4.4-rc3"),
        "version coordinator 0.4.4-rc3, this client 0.4.4-rc3"
    );
}

#[test]
fn two_builds_print_both_and_say_they_differ_1041() {
    assert_eq!(
        version_line("0.4.4-rc3", "0.4.4-rc2"),
        "version coordinator 0.4.4-rc3, this client 0.4.4-rc2 (differs)"
    );
}

#[test]
fn status_prints_the_version_line_last_when_the_coordinator_sent_one_1041() {
    let status = FleetStatus {
        coordinator_version: Some("0.0.1-rc9".into()),
        ..FleetStatus::default()
    };
    let text = status.render();
    assert_eq!(
        text.lines().last().unwrap(),
        version_line("0.0.1-rc9", CLIENT_VERSION)
    );
    assert!(text.contains("(differs)"), "{text}");
}

#[test]
fn status_prints_no_version_line_for_an_older_coordinator_1041() {
    let text = FleetStatus::default().render();
    assert!(!text.contains("version coordinator"), "{text}");
}

#[test]
fn the_version_is_skipped_when_absent_and_an_rc1_reader_ignores_it_1041() {
    let without = serde_json::to_value(FleetStatus::default()).unwrap();
    assert!(without.get("coordinator_version").is_none(), "{without}");

    let with = FleetStatus {
        coordinator_version: Some("0.4.4-rc3".into()),
        ..FleetStatus::default()
    };
    let wire = serde_json::to_string(&with).unwrap();
    let old: Rc1FleetStatus = serde_json::from_str(&wire).unwrap();
    assert_eq!(old.cancelled_before_start_day, 0);
    assert_eq!(old.queue_wait_ms_hour.count, 0);
    let back: FleetStatus = serde_json::from_str(&wire).unwrap();
    assert_eq!(back.coordinator_version.as_deref(), Some("0.4.4-rc3"));
}

#[test]
fn a_reply_from_an_older_coordinator_reads_as_no_version_1041() {
    let wire = serde_json::to_string(&FleetStatus::default()).unwrap();
    let read: FleetStatus = serde_json::from_str(&wire).unwrap();
    assert_eq!(read.coordinator_version, None);
}

#[test]
fn the_queue_reply_carries_the_version_the_same_way_1041() {
    let queue = busfactory_depot_core::api::QueueResponse {
        coordinator_version: Some("0.4.4-rc3".into()),
        ..Default::default()
    };
    let wire = serde_json::to_value(&queue).unwrap();
    assert_eq!(wire["coordinator_version"], "0.4.4-rc3");
    let none = serde_json::to_value(busfactory_depot_core::api::QueueResponse::default()).unwrap();
    assert!(none.get("coordinator_version").is_none());
}
