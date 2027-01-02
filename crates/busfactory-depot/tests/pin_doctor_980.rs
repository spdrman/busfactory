#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use rig::{fleet, request};

const OFF: &str = "[fleet]\npins = false\npin_after_seconds = 3600\n";
const ON: &str = "[fleet]\npins = true\npin_after_seconds = 3600\n";

async fn waiting_fleet(toml: &str, waited_seconds: u64) -> rig::Fleet {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], toml).await;
    fleet.send(request("holder", Arch::Amd64, 16, 86_400));
    fleet.tick().await;
    fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    fleet.advance_seconds(waited_seconds);
    fleet.tick().await;
    fleet
}

#[tokio::test]
async fn pins_off_and_a_passenger_waiting_past_the_pin_age_is_reported_by_the_coordinator_980() {
    let fleet = waiting_fleet(OFF, 3700).await;
    let why = fleet
        .coordinator
        .fleet_status()
        .await
        .pins_off_while_waiting
        .expect("reported");
    assert!(why.contains("fleet.pins is false"), "{why}");
    assert!(why.contains("pins = true"), "{why}");
}

#[tokio::test]
async fn pins_off_and_only_young_waiters_reports_nothing_980() {
    let fleet = waiting_fleet(OFF, 60).await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.pins_off_while_waiting, None);
}

#[tokio::test]
async fn pins_off_and_nobody_waiting_reports_nothing_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], OFF).await;
    fleet.tick().await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.pins_off_while_waiting, None);
}

#[tokio::test]
async fn pins_on_reports_nothing_however_long_a_passenger_waits_980() {
    let fleet = waiting_fleet(ON, 3700).await;
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.pins_off_while_waiting, None);
}
