#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::clock::Clock;
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{fleet, operator, request, Fleet};
use rusqlite::Connection;

const MARGIN_MS: i64 = 180_000;

fn journal(fleet: &Fleet) -> Connection {
    Connection::open(fleet.config.server.state_dir.join("journal.sqlite")).unwrap()
}

fn estimated(key: &str, cpus: u64, estimate: u64) -> serde_json::Value {
    let mut wanted = request(key, Arch::Amd64, cpus, 7200);
    wanted["estimate_seconds"] = estimate.into();
    wanted
}

fn trips_of(fleet: &Fleet, id: TicketId) -> i64 {
    journal(fleet)
        .query_row(
            "SELECT COUNT(*) FROM trips WHERE ticket_id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

fn deadline_of(fleet: &Fleet, id: TicketId, number: i64) -> Option<i64> {
    journal(fleet)
        .query_row(
            "SELECT board_deadline_ms FROM trips WHERE ticket_id = ?1 AND number = ?2",
            rusqlite::params![id.to_string(), number],
            |r| r.get(0),
        )
        .unwrap()
}

struct Scene {
    fleet: Fleet,
    holder: TicketId,
    big: TicketId,
    start: i64,
}

async fn scene(extra: &str) -> Scene {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], extra).await;
    let holder = fleet.send(request("holder", Arch::Amd64, 12, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 16, 600));
    fleet.tick().await;
    let set = fleet.pinned(big);
    assert_eq!(set.len(), 1, "the big passenger holds a pin");
    let start = set[0]["start_at_ms"].as_i64().unwrap();
    Scene {
        fleet,
        holder,
        big,
        start,
    }
}

async fn history(fleet: &Fleet, within: usize, past: usize) {
    for n in 0..within + past {
        let late = n < past;
        let id = fleet.send(estimated(&format!("h{n}"), 2, 300));
        fleet.tick().await;
        fleet.advance_seconds(if late { 400 } else { 100 });
        fleet.backend.finish(&service_name("local", id, 1), 0);
        fleet.tick().await;
    }
}

#[tokio::test]
async fn a_passenger_with_a_five_minute_estimate_boards_under_a_pin_and_one_without_does_not_982() {
    let s = scene("").await;
    let with = s.fleet.send(estimated("with", 2, 300));
    let without = s.fleet.send(request("without", Arch::Amd64, 2, 7200));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Running);
    assert_eq!(s.fleet.state(without), PassengerState::Queued);
    assert_eq!(deadline_of(&s.fleet, with, 1), Some(s.start - MARGIN_MS));
    assert_eq!(deadline_of(&s.fleet, without, 1), None);
    assert_eq!(s.fleet.state(s.big), PassengerState::Queued);
}

#[tokio::test]
async fn estimate_boarding_off_gives_the_behaviour_of_the_pins_alone_982() {
    let s = scene("[fleet]\nestimate_boarding = false\n").await;
    let with = s.fleet.send(estimated("with", 2, 300));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Queued);
    assert_eq!(deadline_of(&s.fleet, with, 1), None);
}

#[tokio::test]
async fn one_still_running_at_its_deadline_is_stopped_and_requeued_and_the_pin_starts_by_its_start_982(
) {
    let s = scene("").await;
    let late = s.fleet.send(estimated("late", 2, 300));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(late), PassengerState::Running);
    s.fleet
        .backend
        .finish(&service_name("local", s.holder, 1), 0);
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(s.big), PassengerState::Queued);
    let deadline = s.start - MARGIN_MS;
    let wait = (deadline - s.fleet.clock.now_ms() as i64) / 1000 + 1;
    s.fleet.advance_seconds(wait as u64);
    s.fleet.tick().await;
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(s.big), PassengerState::Running);
    assert!(
        s.fleet.clock.now_ms() as i64 <= s.start,
        "by its guaranteed start"
    );
    assert_eq!(s.fleet.state(late), PassengerState::Queued);
    assert_eq!(trips_of(&s.fleet, late), 2);
    assert_eq!(s.fleet.audited("pin_stop").len(), 1);
    let reason = s.fleet.status(late).reason.unwrap_or_default();
    assert!(
        reason.contains("stopped for a pinned passenger"),
        "{reason}"
    );
    let db = journal(&s.fleet);
    let (avoid, auto, rights): (Option<String>, i64, i64) = db
        .query_row(
            "SELECT avoid_bus, auto, pin_requeue FROM trips WHERE ticket_id = ?1 AND number = 2",
            [late.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((avoid, auto, rights), (None, 0, 1));
    for _ in 0..3 {
        s.fleet.advance_seconds(60);
        s.fleet.tick().await;
    }
    assert_eq!(trips_of(&s.fleet, late), 2, "stopped once and only once");
    assert_eq!(deadline_of(&s.fleet, late, 2), None);
}

#[tokio::test]
async fn the_deadline_survives_a_coordinator_restart_982() {
    let s = scene("").await;
    let late = s.fleet.send(estimated("late", 2, 300));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(late), PassengerState::Running);
    let (fleet, start) = (s.fleet.restart(), s.start);
    fleet.tick().await;
    let wait = (start - MARGIN_MS - fleet.clock.now_ms() as i64) / 1000 + 1;
    fleet.advance_seconds(wait as u64);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(late), PassengerState::Queued);
    assert_eq!(trips_of(&fleet, late), 2);
}

#[tokio::test]
async fn seven_overruns_in_twenty_suspend_rule_c_and_the_reason_says_until_when_982() {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    history(&fleet, 13, 7).await;
    fleet.send(request("holder", Arch::Amd64, 12, 7200));
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 16, 600));
    fleet.tick().await;
    assert_eq!(fleet.pinned(big).len(), 1);
    let candidate = fleet.send(estimated("candidate", 2, 300));
    fleet.tick().await;
    assert_eq!(fleet.state(candidate), PassengerState::Queued);
    let reason = fleet.status(candidate).reason.unwrap_or_default();
    assert!(
        reason.contains("boarding on an estimate is off for") && reason.contains("until"),
        "{reason}"
    );
}

#[tokio::test]
async fn one_overrun_in_three_and_four_in_twenty_suspend_nobody_982() {
    for (within, past) in [(2, 1), (16, 4)] {
        let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
        history(&fleet, within, past).await;
        fleet.send(request("holder", Arch::Amd64, 12, 7200));
        fleet.tick().await;
        let big = fleet.send(request("big", Arch::Amd64, 16, 600));
        fleet.tick().await;
        assert_eq!(fleet.pinned(big).len(), 1);
        let candidate = fleet.send(estimated("candidate", 2, 300));
        fleet.tick().await;
        assert_eq!(
            fleet.state(candidate),
            PassengerState::Running,
            "{past} overruns in {}",
            within + past
        );
    }
}

#[tokio::test]
async fn a_passenger_is_not_stopped_when_the_pin_it_boarded_under_was_released_982() {
    let s = scene("").await;
    let with = s.fleet.send(estimated("with", 2, 300));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Running);
    s.fleet.coordinator.cancel(&operator(), s.big).unwrap();
    s.fleet.tick().await;
    s.fleet.tick().await;
    let wait = (s.start - MARGIN_MS - s.fleet.clock.now_ms() as i64) / 1000 + 1;
    s.fleet.advance_seconds(wait as u64);
    s.fleet.tick().await;
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Running);
    assert_eq!(trips_of(&s.fleet, with), 1);
    assert_eq!(s.fleet.audited("pin_deadline_dropped").len(), 1);
}

#[tokio::test]
async fn a_passenger_whose_command_ended_is_not_stopped_at_its_deadline_982() {
    let s = scene("").await;
    let with = s.fleet.send(estimated("with", 2, 300));
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Running);
    s.fleet.backend.finish(&service_name("local", with, 1), 0);
    let wait = (s.start - MARGIN_MS - s.fleet.clock.now_ms() as i64) / 1000 + 1;
    s.fleet.advance_seconds(wait as u64);
    s.fleet.tick().await;
    s.fleet.tick().await;
    assert_eq!(s.fleet.state(with), PassengerState::Succeeded);
    assert_eq!(trips_of(&s.fleet, with), 1);
    assert!(s.fleet.audited("pin_stop").is_empty());
}
