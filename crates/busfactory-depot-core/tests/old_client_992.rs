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
    let read = old_client_reads(&FleetStatus::default()).unwrap();
    assert_eq!(read.queue_wait_ms_hour, Spread::default());
    assert_eq!(read.queue_wait_ms_day, Spread::default());
    assert_eq!(read.run_time_ms_hour, Spread::default());
    assert_eq!(read.run_time_ms_day, Spread::default());
    assert_eq!(read.cancelled_before_start_day, 0);
}

#[test]
fn an_old_client_reads_a_status_with_three_waits_992() {
    let status = FleetStatus {
        queue_wait_ms_hour: Spread {
            count: 3,
            ..Spread::default()
        },
        queue_wait_spread_hour: stats::spread(&[1, 2, 3]),
        ..FleetStatus::default()
    };
    let read = old_client_reads(&status).unwrap();
    assert_eq!(read.queue_wait_ms_hour.count, 3);
}

#[test]
fn an_old_client_reads_a_status_with_twenty_waits_992() {
    let values: Vec<u64> = (1..=20).collect();
    let status = FleetStatus {
        queue_wait_spread_hour: stats::spread(&values),
        queue_wait_spread_day: stats::spread(&values),
        ..FleetStatus::default()
    };
    let read = old_client_reads(&status).unwrap();
    assert_eq!(read.queue_wait_ms_day, Spread::default());
    assert_eq!(status.queue_wait_spread_hour.p95, Some(19));
}
