#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::{Arch, Availability, BusLoad};
use busfactory_depot_core::driver::{service_name, TaskState};
use busfactory_depot_core::PassengerState;
use rig::{fleet, request};

const BUSY: BusLoad = BusLoad {
    cpu_pct: 5,
    io_pct: 90,
    memory_pct: 5,
    load1_x100: 100,
    cpu_busy_pct: None,
};
const CALM: BusLoad = BusLoad {
    cpu_pct: 5,
    io_pct: 0,
    memory_pct: 5,
    load1_x100: 100,
    cpu_busy_pct: None,
};

fn light(mut wanted: serde_json::Value) -> serde_json::Value {
    wanted["profile"] = "docs".into();
    wanted
}

#[tokio::test]
async fn nothing_boards_past_the_pinned_start_in_the_first_pass_after_a_restart_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.send(request("holder", Arch::Amd64, 8, 3600));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let late = fleet.send(request("late", Arch::Amd64, 6, 7200));
    fleet.tick().await;
    assert_eq!(fleet.state(late), PassengerState::Queued);
    let waiting = fleet.status(big).reason.unwrap_or_default();
    assert!(
        waiting.starts_with("number "),
        "the restart reads this wording to find the waiting passengers: {waiting}"
    );
    let fleet = fleet.restart();
    let ends_first = fleet.send(request("ends-first", Arch::Amd64, 6, 600));
    fleet.tick().await;
    assert_eq!(
        fleet.state(late),
        PassengerState::Queued,
        "{late} boarded past the start of {big}"
    );
    assert_eq!(fleet.state(ends_first), PassengerState::Running);
}

#[tokio::test]
async fn two_pins_on_two_buses_come_back_after_a_restart_980() {
    let fleet = fleet(&[("m1", Arch::Amd64, 16), ("m2", Arch::Amd64, 16)], "").await;
    fleet.send(request("holder-1", Arch::Amd64, 10, 3600));
    fleet.send(request("holder-2", Arch::Amd64, 10, 7200));
    fleet.tick().await;
    let first = fleet.send(request("big-1", Arch::Amd64, 12, 600));
    fleet.advance_seconds(1);
    let second = fleet.send(request("big-2", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let before = [fleet.pinned(first), fleet.pinned(second)];
    assert_eq!(before[0].len(), 1);
    assert_eq!(before[1].len(), 1);
    assert_ne!(before[0][0]["bus"], before[1][0]["bus"]);
    let fleet = fleet.restart();
    fleet.tick().await;
    let after = [fleet.pinned(first), fleet.pinned(second)];
    for (was, now) in before.iter().zip(&after) {
        assert_eq!(now.len(), 2, "each pin is given again once");
        assert!(now[1]["start_at_ms"].as_u64() <= was[0]["start_at_ms"].as_u64());
    }
    assert_ne!(after[0][1]["bus"], after[1][1]["bus"]);
}

#[tokio::test]
async fn a_saved_reason_for_a_passenger_that_started_while_down_pins_nothing_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    let holder = fleet.send(request("holder", Arch::Amd64, 8, 3600));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.backend.finish(&service_name("local", holder, 1), 0);
    let fleet = fleet.restart();
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Running);
    let small = fleet.send(request("small", Arch::Amd64, 2, 7200));
    fleet.tick().await;
    assert_eq!(fleet.state(small), PassengerState::Running);
    assert_eq!(
        fleet.pinned(big).len(),
        1,
        "no second pin for a passenger that is running"
    );
    assert!(fleet.audited("pin_released").is_empty());
}

#[tokio::test]
async fn a_young_waiter_is_not_pinned_early_by_a_restart_and_counts_from_its_creation_980() {
    let fleet = fleet(
        &[("mars", Arch::Amd64, 16)],
        "[fleet]\npin_after_seconds = 3600\n",
    )
    .await;
    fleet.send(request("holder", Arch::Amd64, 8, 86_400));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    fleet.advance_seconds(1200);
    fleet.tick().await;
    assert!(fleet.pinned(big).is_empty());
    let fleet = fleet.restart();
    fleet.tick().await;
    assert!(
        fleet.pinned(big).is_empty(),
        "pinned 20 minutes in by the restart"
    );
    fleet.advance_seconds(2200);
    fleet.tick().await;
    assert!(
        fleet.pinned(big).is_empty(),
        "pinned at 3400 s from its creation"
    );
    fleet.advance_seconds(300);
    fleet.tick().await;
    assert_eq!(
        fleet.pinned(big).len(),
        1,
        "not pinned at 3700 s from its creation"
    );
}

#[tokio::test]
async fn a_cooling_bus_keeps_its_pin_and_the_pinned_passenger_goes_first_when_it_cools_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    let holder = fleet.send(request("holder", Arch::Amd64, 8, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    let starter = fleet.send(request("starter", Arch::Amd64, 2, 7200));
    fleet.coordinator.reconcile().await.unwrap();
    fleet.backend.set_task(
        &service_name("local", starter, 1),
        TaskState::Starting,
        None,
    );
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.state(starter), PassengerState::Starting);
    fleet.advance_seconds(601);
    for _ in 0..2 {
        fleet.backend.set_task(
            &service_name("local", starter, 1),
            TaskState::Starting,
            None,
        );
        fleet.tick().await;
    }
    fleet.finish(holder).await;
    let after = fleet.send(request("after", Arch::Amd64, 2, 7200));
    fleet.tick().await;
    assert_eq!(
        fleet.state(big),
        PassengerState::Queued,
        "the bus is still cooling: starter {:?} trip {} {:?} audit {:?}",
        fleet.state(starter),
        fleet.status(starter).trip.number,
        fleet.status(big).reason,
        fleet
            .coordinator
            .audit_since(0)
            .unwrap()
            .iter()
            .map(|e| e.kind.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(fleet.state(after), PassengerState::Queued);
    assert!(fleet.audited("pin_released").is_empty());
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.advance_seconds(601);
    fleet.tick().await;
    assert_eq!(
        fleet.state(big),
        PassengerState::Running,
        "{:?}",
        fleet.status(big).reason
    );
}

#[tokio::test]
async fn a_bus_waiting_for_a_load_reading_keeps_the_pin_and_the_pinned_passenger_goes_first_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.coordinator.report_load("mars", CALM);
    fleet.send(request("first", Arch::Amd64, 2, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let rival = fleet.send(request("rival", Arch::Amd64, 2, 7200));
    fleet.tick().await;
    assert_eq!(
        fleet.state(rival),
        PassengerState::Queued,
        "{:?}",
        fleet.status(rival).reason
    );
    assert!(fleet.audited("pin_released").is_empty());
    fleet.advance_seconds(120);
    fleet.coordinator.report_load("mars", CALM);
    fleet.tick().await;
    assert_eq!(
        fleet.state(big),
        PassengerState::Running,
        "{:?}",
        fleet.status(big).reason
    );
    assert_eq!(fleet.state(rival), PassengerState::Queued);
}

#[tokio::test]
async fn a_bus_that_is_gone_for_119_seconds_keeps_its_pin_and_for_121_seconds_loses_it_980() {
    let fleet = fleet(&[("m1", Arch::Amd64, 16), ("m2", Arch::Amd64, 16)], "").await;
    fleet.send(request("holder-1", Arch::Amd64, 10, 7200));
    fleet.send(request("holder-2", Arch::Amd64, 10, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let pinned_on = fleet.pinned(big)[0]["bus"].as_str().unwrap().to_string();
    let other = if pinned_on == "m1" { "m2" } else { "m1" };
    fleet.backend.remove_bus(&pinned_on);
    fleet.tick().await;
    fleet.advance_seconds(119);
    fleet.tick().await;
    assert!(
        fleet.audited("pin_released").is_empty(),
        "released after 119 s"
    );
    fleet.advance_seconds(2);
    fleet.tick().await;
    let released = fleet.audited("pin_released");
    assert_eq!(released.len(), 1, "{released:?}");
    assert_eq!(released[0]["bus"], pinned_on);
    let again = fleet.pinned(big);
    assert_eq!(again.len(), 2, "given again on the other bus");
    assert_eq!(again[1]["bus"], other);
}

#[tokio::test]
async fn a_bus_that_is_not_ready_releases_its_pin_at_once_980() {
    let fleet = fleet(&[("m1", Arch::Amd64, 16), ("m2", Arch::Amd64, 16)], "").await;
    fleet.send(request("holder-1", Arch::Amd64, 10, 7200));
    fleet.send(request("holder-2", Arch::Amd64, 10, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let pinned_on = fleet.pinned(big)[0]["bus"].as_str().unwrap().to_string();
    fleet
        .backend
        .set_availability(&pinned_on, Availability::Draining);
    fleet.tick().await;
    assert_eq!(fleet.audited("pin_released").len(), 1);
    assert_eq!(fleet.pinned(big).len(), 2);
}

#[tokio::test]
async fn a_pinned_start_that_passes_while_the_bus_is_held_back_is_a_slip_and_is_audited_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.coordinator.report_load("mars", CALM);
    let holder = fleet.send(light(request("holder", Arch::Amd64, 8, 600)));
    fleet.tick().await;
    let big = fleet.send(light(request("big", Arch::Amd64, 12, 600)));
    fleet.tick().await;
    let first = fleet.pinned(big);
    assert_eq!(first.len(), 1);
    fleet.advance_seconds(1);
    fleet.coordinator.report_load("mars", BUSY);
    fleet.finish(holder).await;
    for _ in 0..20 {
        fleet.advance_seconds(60);
        fleet.coordinator.report_load("mars", BUSY);
        fleet.tick().await;
    }
    assert_eq!(fleet.state(big), PassengerState::Queued);
    let slips = fleet.audited("pin_slip");
    assert!(
        slips.iter().any(|d| d["passenger"] == big.to_string()),
        "the first start passed with no pin_slip row: {slips:?}"
    );
    assert!(fleet.audited("pin_released").is_empty());
    fleet.coordinator.report_load("mars", CALM);
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Running);
}
