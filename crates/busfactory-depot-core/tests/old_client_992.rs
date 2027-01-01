use busfactory_depot_core::api::{FleetStatus, Spread};
use busfactory_depot_core::stats;

#[derive(serde::Deserialize)]
struct OldFleetStatus {
    queue_wait_ms_hour: Spread,
    queue_wait_ms_day: Spread,
    run_time_ms_hour: Spread,
    run_time_ms_day: Spread,
    cancelled_before_start_day: u32,
}

fn old_client_reads(status: &FleetStatus) -> Result<OldFleetStatus, serde_json::Error> {
    serde_json::from_str::<OldFleetStatus>(&serde_json::to_string(status).unwrap())
}

#[test]
fn an_old_client_reads_the_status_of_a_quiet_fleet_992() {
    let read = old_client_reads(&FleetStatus::default());
    assert!(read.is_ok(), "{:?}", read.err());
}

#[test]
fn an_old_client_reads_a_status_with_three_waits_992() {
    let mut status = FleetStatus::default();
    status.queue_wait_ms_hour.count = 3;
    let read = old_client_reads(&status);
    assert!(read.is_ok(), "{:?}", read.err());
}

#[test]
fn an_old_client_reads_a_status_with_twenty_waits_992() {
    let values: Vec<u64> = (1..=20).collect();
    let text = serde_json::to_string(&stats::spread(&values)).unwrap();
    let read = serde_json::from_str::<Spread>(&text);
    assert!(read.is_ok(), "{:?}", read.err());
}
