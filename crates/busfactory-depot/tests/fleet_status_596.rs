#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::report::{FinalReport, Termination};
use busfactory_depot_core::PassengerState;
use fleet_rig::{alice, fleet, size, GIB};

#[tokio::test]
async fn the_fleet_status_counts_the_queue_and_times_the_waits_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let a = fleet.submit("a", 2);
    let _b = fleet.submit("b", 2);
    let _c = fleet.submit("c", 2);
    fleet.tick().await;
    fleet.clock.advance(300_000);
    fleet.finish(a).await;
    let d = fleet.submit("d", 4);
    fleet.clock.advance(120_000);

    let status = fleet.coordinator.fleet_status().await;
    let states: Vec<_> = [a, _b, _c, d].iter().map(|j| fleet.state(*j)).collect();
    let held =
        status.queue.get("running").unwrap_or(&0) + status.queue.get("starting").unwrap_or(&0);
    assert_eq!(held, 2, "{:?} {:?}", status.queue, states);
    assert_eq!(status.queue.get("queued"), Some(&1), "{:?}", status.queue);
    assert_eq!(status.oldest_pending_age_ms, Some(120_000));
    assert_eq!(
        (
            status.queue_wait_spread_hour.count,
            status.queue_wait_spread_hour.p50,
            status.queue_wait_spread_hour.p95
        ),
        (4, None, None)
    );
    assert_eq!(status.queue_wait_ms_day, status.queue_wait_ms_hour);
    assert_eq!(status.queue_wait_spread_day, status.queue_wait_spread_hour);
    assert_eq!(
        (
            status.run_time_ms_hour.count,
            status.run_time_ms_hour.p50,
            status.run_time_ms_hour.p95
        ),
        (1, 300_000, 300_000)
    );
    assert_eq!(status.cancelled_before_start_day, 0);

    fleet.coordinator.cancel(&alice(), d).unwrap();
    fleet.tick().await;
    assert_eq!(fleet.state(d), PassengerState::Cancelled);
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.cancelled_before_start_day, 1);
    assert_eq!(status.queue.get("queued"), None);
    assert_eq!(status.oldest_pending_age_ms, None);
}

#[tokio::test]
async fn waits_older_than_the_window_leave_the_hour_but_stay_in_the_day_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let a = fleet.submit("a", 2);
    fleet.tick().await;
    fleet.finish(a).await;
    fleet.clock.advance(2 * 3600 * 1000);
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.run_time_ms_hour.count, 0);
    assert_eq!(status.run_time_ms_day.count, 1);
    fleet.clock.advance(23 * 3600 * 1000);
    assert_eq!(
        fleet.coordinator.fleet_status().await.run_time_ms_day.count,
        0
    );
}

#[tokio::test]
async fn removals_that_will_not_go_are_counted_once_past_the_stop_grace_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let a = fleet.submit("a", 2);
    fleet.tick().await;
    assert_eq!(fleet.coordinator.fleet_status().await.stuck_removals, 0);
    fleet.backend.set_removals_fail(true);
    fleet.finish(a).await;
    assert_eq!(fleet.coordinator.fleet_status().await.stuck_removals, 0);
    fleet.clock.advance(121_000);
    fleet.tick().await;
    assert!(fleet.coordinator.fleet_status().await.stuck_removals >= 1);
}

#[tokio::test]
async fn the_status_shows_how_long_a_pass_took_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    assert_eq!(
        fleet.coordinator.fleet_status().await.pass_duration_ms,
        None
    );
    fleet.tick().await;
    assert!(fleet
        .coordinator
        .fleet_status()
        .await
        .pass_duration_ms
        .is_some());
}

#[tokio::test]
async fn each_bus_says_which_resource_binds_first_596() {
    let fleet = fleet(&[("w1", size(8, 64))]);
    fleet.submit("a", 2);
    fleet.tick().await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.buses.len(), 1);
    let bus = &status.buses[0];
    assert_eq!(bus.hostname, "w1");
    assert_eq!(bus.capacity, size(8, 64));
    assert_eq!(bus.reserved, Some(size(2, 1)));
    assert_eq!(bus.binds_first.as_deref(), Some("cpu"));

    let mut heavy = fleet_rig::request("heavy", 1);
    heavy.resources.memory_bytes = 60 * GIB;
    fleet.coordinator.submit(&alice(), &heavy).unwrap();
    fleet.tick().await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.buses[0].binds_first.as_deref(), Some("memory"));
}

#[tokio::test]
async fn the_peak_memory_a_passenger_reached_is_set_against_what_it_reserved_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let a = fleet.submit("a", 2);
    fleet.tick().await;
    let passenger = fleet.coordinator.status(&alice(), a).unwrap();
    let report = FinalReport {
        ticket_id: passenger.id,
        trip_id: passenger.trip.id,
        termination: Termination::Exited,
        command_exit_code: Some(0),
        signal: None,
        started_at_ms: 1,
        finished_at_ms: 2,
        last_log_seq: 0,
        logs_truncated: false,
        parcels: Vec::new(),
        parcel_counts: Vec::new(),
        missing_parcels: Vec::new(),
        oom_killed: false,
        peak_memory_bytes: Some(GIB / 2),
        peak_anon_bytes: None,
        cache: None,
        keep: None,
        cpu_usec: None,
        memory_stall_percent: None,
        refault_bytes: None,
        message: None,
        collection_error: None,
    };
    fleet
        .coordinator
        .runner_report(&passenger, &report)
        .unwrap();
    fleet.backend.finish(&service_name("local", a, 1), 0);
    fleet.tick().await;
    let spread = fleet
        .coordinator
        .fleet_status()
        .await
        .memory_peak_percent_of_reserved_day;
    assert_eq!((spread.count, spread.p50, spread.p95), (1, 50, 50));
}
