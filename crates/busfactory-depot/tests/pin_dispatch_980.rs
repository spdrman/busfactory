#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::{Arch, Availability, BusLoad};
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{fleet, request, Fleet};

fn light(mut wanted: serde_json::Value) -> serde_json::Value {
    wanted["profile"] = "docs".into();
    wanted
}

fn short(id: TicketId) -> String {
    id.to_string()[..8].to_string()
}

#[tokio::test]
async fn a_passenger_gets_a_pin_only_after_thirty_minutes_of_waiting_for_room_980() {
    let fleet = fleet(
        &[("mars", Arch::Amd64, 16)],
        "[fleet]\npin_after_seconds = 1800\n",
    )
    .await;
    fleet.send(request("holder", Arch::Amd64, 8, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    fleet.advance_seconds(1740);
    let early = fleet.send(request("early", Arch::Amd64, 6, 7200));
    fleet.tick().await;
    assert_eq!(
        fleet.state(early),
        PassengerState::Running,
        "big passenger {big} has waited 29 minutes and must not hold a pin yet"
    );
    assert!(fleet.pinned(big).is_empty());
    let waiting = fleet.status(big).reason.unwrap_or_default();
    assert!(waiting.contains("gets a pin at"), "{waiting}");
    fleet.finish(early).await;
    fleet.advance_seconds(70);
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1, "pinned at 30 minutes");
    let late = fleet.send(request("late", Arch::Amd64, 6, 7200));
    fleet.advance_seconds(1);
    let ends_first = fleet.send(request("ends-first", Arch::Amd64, 6, 600));
    fleet.tick().await;
    assert_eq!(fleet.state(late), PassengerState::Queued);
    assert_eq!(fleet.state(ends_first), PassengerState::Running);
    let why = fleet.status(late).reason.unwrap_or_default();
    assert!(
        why.contains(&format!(
            "would still be on mars when {} starts at",
            short(big)
        )),
        "{why}"
    );
}

#[tokio::test]
async fn the_oldest_waiting_passenger_gets_the_free_pin_ahead_of_priority_980() {
    let fleet = fleet(
        &[("mars", Arch::Amd64, 16)],
        "[buses.mars]\n[queues.default]\nbuses = [\"mars\"]\n[queues.fast]\nbuses = [\"mars\"]\npriority = 80\n",
    )
    .await;
    fleet.send(request("holder", Arch::Amd64, 10, 7200));
    fleet.tick().await;
    let oldest = fleet.send(request("oldest", Arch::Amd64, 12, 600));
    fleet.advance_seconds(1);
    let mut urgent = request("urgent", Arch::Amd64, 12, 600);
    urgent["priority"] = "high".into();
    let urgent = fleet.send(urgent);
    fleet.advance_seconds(1);
    let mut faster = request("faster", Arch::Amd64, 12, 600);
    faster["queue"] = "fast".into();
    let faster = fleet.send(faster);
    fleet.tick().await;
    assert_eq!(fleet.pinned(oldest).len(), 1);
    assert!(fleet.pinned(urgent).is_empty());
    assert!(fleet.pinned(faster).is_empty());
}

#[tokio::test]
async fn a_pin_survives_a_restart_with_the_same_or_an_earlier_start_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    let holder = fleet.send(request("holder", Arch::Amd64, 8, 3600));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    let first = fleet.pinned(big);
    assert_eq!(first.len(), 1);
    let fleet = fleet.restart();
    let small = fleet.send(request("small", Arch::Amd64, 6, 7200));
    fleet.tick().await;
    assert_eq!(
        fleet.state(small),
        PassengerState::Queued,
        "small passenger {small} boarded in the first pass after a restart"
    );
    let again = fleet.pinned(big);
    assert_eq!(again.len(), 2, "the pin is given again after the restart");
    let at = |d: &serde_json::Value| d["start_at_ms"].as_u64().unwrap();
    assert!(at(&again[1]) <= at(&first[0]));
    fleet.finish(holder).await;
    assert_eq!(fleet.state(big), PassengerState::Running);
    assert_eq!(fleet.state(small), PassengerState::Queued);
}

#[tokio::test]
async fn a_disk_group_of_two_buses_shares_its_heavy_slots_under_one_pin_980() {
    let fleet = fleet(
        &[("m1", Arch::Amd64, 16), ("m2", Arch::Amd64, 16)],
        "[buses.m1]\ndisk_group = \"nas\"\n[buses.m2]\ndisk_group = \"nas\"\n[disk_groups.nas]\ndisk_slots = 2\n",
    )
    .await;
    fleet.send(request("heavy-holder", Arch::Amd64, 1, 7200));
    fleet.tick().await;
    let first = fleet.send(light(request("light-1", Arch::Amd64, 12, 1800)));
    let second = fleet.send(light(request("light-2", Arch::Amd64, 12, 3600)));
    fleet.tick().await;
    let head = fleet.send(request("head", Arch::Amd64, 10, 600));
    fleet.advance_seconds(1);
    let small = fleet.send(request("small-heavy", Arch::Amd64, 2, 9000));
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(fleet.pinned(head).len(), 1);
    assert_eq!(
        fleet.state(small),
        PassengerState::Queued,
        "small heavy passenger {small} takes the group slot that head {head} needs when {first} or {second} ends"
    );
    fleet.advance_seconds(1700);
    fleet.finish(first).await;
    assert_eq!(
        fleet.state(head),
        PassengerState::Running,
        "head {:?} small {:?} first {:?} pins {:?} {:?}",
        fleet.status(head).reason,
        fleet.status(small).reason,
        fleet.status(first).placement,
        fleet.audited("pin_set"),
        fleet.audited("pin_moved")
    );
}

async fn holders_then_two_pinned(a_timeout: u64) -> (Fleet, TicketId, TicketId, [TicketId; 2]) {
    let fleet = fleet(&[("m1", Arch::Amd64, 16), ("m2", Arch::Amd64, 16)], "").await;
    fleet.backend.set_availability("m2", Availability::Draining);
    fleet.send(request("a-1", Arch::Amd64, 8, a_timeout));
    fleet.send(request("a-2", Arch::Amd64, 8, a_timeout));
    fleet.tick().await;
    fleet.backend.set_availability("m2", Availability::Ready);
    fleet.backend.set_availability("m1", Availability::Draining);
    let b1 = fleet.send(request("b-1", Arch::Amd64, 8, 1000));
    let b2 = fleet.send(request("b-2", Arch::Amd64, 8, 1000));
    fleet.tick().await;
    fleet.backend.set_availability("m1", Availability::Ready);
    let first = fleet.send(request("first", Arch::Amd64, 12, 600));
    fleet.advance_seconds(1);
    let second = fleet.send(request("second", Arch::Amd64, 12, 600));
    fleet.tick().await;
    (fleet, first, second, [b1, b2])
}

#[tokio::test]
async fn a_pin_moves_to_a_bus_that_starts_it_much_earlier_980() {
    let (fleet, first, second, [b1, b2]) = holders_then_two_pinned(5000).await;
    assert_eq!(fleet.pinned(first)[0]["bus"], "m2");
    assert_eq!(fleet.pinned(second)[0]["bus"], "m1");
    fleet.advance_seconds(1000);
    fleet.finish(b1).await;
    fleet.finish(b2).await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    let moved = fleet.audited("pin_moved");
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(moved[0]["passenger"], second.to_string());
    assert_eq!(moved[0]["to"], "m2");
}

#[tokio::test]
async fn a_pin_stays_when_the_other_bus_is_only_a_little_earlier_980() {
    let (fleet, first, second, [b1, b2]) = holders_then_two_pinned(1700).await;
    assert_eq!(fleet.pinned(first)[0]["bus"], "m2");
    assert_eq!(fleet.pinned(second)[0]["bus"], "m1");
    fleet.advance_seconds(1000);
    fleet.finish(b1).await;
    fleet.finish(b2).await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert!(fleet.audited("pin_moved").is_empty());
}

#[tokio::test]
async fn a_pinned_passenger_is_not_ended_by_the_fleet_queue_timeout_while_its_start_is_bounded_980()
{
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    let holder = fleet.send(request("holder", Arch::Amd64, 12, 14_000));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 8, 600));
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.advance_seconds(10_900);
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    fleet.advance_seconds(100);
    fleet.finish(holder).await;
    assert_eq!(fleet.state(big), PassengerState::Running);
}

#[tokio::test]
async fn an_explicit_queue_timeout_still_ends_a_pinned_passenger_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.send(request("holder", Arch::Amd64, 12, 14_000));
    fleet.tick().await;
    let mut wanted = request("big", Arch::Amd64, 8, 600);
    wanted["queue_timeout_seconds"] = 3000.into();
    let big = fleet.send(wanted);
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.advance_seconds(3100);
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::TimedOut);
}

#[tokio::test]
async fn a_pin_survives_its_bus_being_held_back_and_the_pinned_passenger_goes_first_980() {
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
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.coordinator.report_load("mars", CALM);
    let holder = fleet.send(light(request("holder", Arch::Amd64, 8, 7200)));
    fleet.tick().await;
    let big = fleet.send(light(request("big", Arch::Amd64, 12, 600)));
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.advance_seconds(1);
    let mut urgent = light(request("urgent", Arch::Amd64, 6, 7200));
    urgent["priority"] = "high".into();
    let urgent = fleet.send(urgent);
    for minute in 0..10 {
        fleet.coordinator.report_load("mars", BUSY);
        if minute == 5 {
            fleet.finish(holder).await;
        }
        fleet.advance_seconds(60);
        fleet.coordinator.report_load("mars", BUSY);
        fleet.tick().await;
    }
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(fleet.state(urgent), PassengerState::Queued);
    assert!(fleet.audited("pin_released").is_empty());
    assert_eq!(fleet.pinned(big).len(), 1);
    fleet.coordinator.report_load("mars", CALM);
    fleet.tick().await;
    assert_eq!(
        fleet.state(big),
        PassengerState::Running,
        "pinned passenger {big} was not placed first when the hold lifted"
    );
    assert_eq!(fleet.state(urgent), PassengerState::Queued);
}

#[tokio::test]
async fn a_default_passenger_is_never_pinned_to_a_bus_its_queue_only_borrows_980() {
    let fleet = fleet(
        &[("plain", Arch::Amd64, 16), ("colima", Arch::Amd64, 16)],
        "[buses.plain]\n[buses.colima]\n[queues.bench]\nbuses = [\"colima\"]\nlend_to = [\"default\"]\npriority = 100\n",
    )
    .await;
    let mut bench = request("bench", Arch::Amd64, 8, 1000);
    bench["queue"] = "bench".into();
    fleet.send(bench);
    fleet.tick().await;
    fleet.send(request("holder", Arch::Amd64, 10, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    let pins = fleet.pinned(big);
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0]["bus"], "plain");
}

#[tokio::test]
async fn with_pins_off_the_old_barrier_holds_small_ones_behind_the_head_and_no_pin_is_set_980() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "[fleet]\npins = false\n").await;
    fleet.send(request("holder", Arch::Amd64, 8, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.advance_seconds(1);
    let small = fleet.send(request("small", Arch::Amd64, 6, 7200));
    fleet.tick().await;
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(fleet.state(small), PassengerState::Queued);
    assert!(fleet.audited("pin_set").is_empty());
}
