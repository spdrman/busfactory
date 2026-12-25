#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::PassengerState;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::bus::BusLoad;
use rig::{Rig, request, rig_with};

const CALM: BusLoad = BusLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
    cpu_busy_pct: None,
};

async fn capped_at_one() -> Rig {
    rig_with(|config, _| {
        config.fleet = DepotConfig::parse("[fleet]\nunreported_max_passengers = 1\n")
            .unwrap()
            .fleet;
    })
    .await
}

fn submit(rig: &Rig, key: &str) -> busfactory_depot_core::TicketId {
    rig.coordinator
        .submit(&rig::operator(), &request(key, &[]))
        .unwrap()
        .ticket_id
}

#[test]
fn issue_723_the_cap_is_a_fleet_setting_that_refuses_zero() {
    let fleet = DepotConfig::parse("[fleet]\nunreported_max_passengers = 2\n")
        .unwrap()
        .fleet;
    assert!(
        format!("{fleet:?}").contains("unreported_max_passengers: Some(2)"),
        "{fleet:?}"
    );
    let refused = DepotConfig::parse("[fleet]\nunreported_max_passengers = 0\n")
        .unwrap_err()
        .to_string();
    assert!(refused.contains("unreported_max_passengers"), "{refused}");
}

#[tokio::test]
async fn issue_723_a_bus_with_no_report_takes_one_passenger_and_the_next_waits() {
    let rig = capped_at_one().await;
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Queued);
    let reason = rig.status(second).reason.unwrap_or_default();
    assert!(reason.contains("no load report"), "{reason}");
}

#[tokio::test]
async fn issue_723_a_bus_with_a_fresh_report_is_not_capped() {
    let rig = capped_at_one().await;
    rig.coordinator.report_load("w1", CALM);
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.clock.advance(11_000);
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Running);
}

#[tokio::test]
async fn issue_723_buses_say_why_a_silent_bus_is_held() {
    let rig = capped_at_one().await;
    submit(&rig, "first-723");
    submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    let buses = rig.coordinator.buses().await.buses;
    let held = buses[0].held_back.clone().unwrap_or_default();
    assert!(held.contains("no load report"), "{held:?}");
}

#[tokio::test]
async fn issue_723_without_the_setting_a_silent_bus_is_unlimited_as_before() {
    let rig = rig_with(|_, _| {}).await;
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Running);
}

#[tokio::test]
async fn issue_723_a_bus_whose_report_goes_stale_is_capped_until_it_reports_again() {
    let rig = capped_at_one().await;
    rig.coordinator.report_load("w1", CALM);
    let first = submit(&rig, "first-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    rig.clock.advance(61_000);
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Queued);
    let reason = rig.status(second).reason.unwrap_or_default();
    assert!(reason.contains("no load report"), "{reason}");
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(second), PassengerState::Running);
}
