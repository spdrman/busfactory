#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{fleet, request};

#[tokio::test]
#[ignore = "red until #980"]
async fn an_amd64_big_passenger_behind_a_waiting_arm64_head_is_protected_on_mars_978() {
    let fleet = fleet(
        &[
            ("mars", Arch::Amd64, 16),
            ("docker-desktop", Arch::Arm64, 8),
        ],
        "",
    )
    .await;
    let on_mars = fleet.send(request("on-mars", Arch::Amd64, 8, 3600));
    let on_arm = fleet.send(request("on-arm", Arch::Arm64, 8, 3600));
    fleet.tick().await;
    assert_eq!(fleet.state(on_mars), PassengerState::Running);
    assert_eq!(fleet.state(on_arm), PassengerState::Running);
    let head = fleet.send(request("arm-head", Arch::Arm64, 4, 600));
    fleet.advance_seconds(1);
    let big = fleet.send(request("big", Arch::Amd64, 12, 600));
    fleet.advance_seconds(1);
    let small = fleet.send(request("small", Arch::Amd64, 6, 7200));
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(fleet.state(big), PassengerState::Queued);
    assert_eq!(
        fleet.state(small),
        PassengerState::Queued,
        "small passenger {small} boarded MARS although it outlasts the start of big passenger {big}"
    );
    fleet.advance_seconds(3000);
    fleet.finish(on_mars).await;
    assert_eq!(
        fleet.state(big),
        PassengerState::Running,
        "big passenger {big} did not get MARS when its holder left"
    );
}

#[tokio::test]
async fn a_small_heavy_passenger_that_fits_the_spare_at_the_head_start_still_boards_978() {
    let fleet = fleet(
        &[("mars", Arch::Amd64, 16)],
        "[buses.mars]\ndisk_slots = 3\n",
    )
    .await;
    fleet.send(request("holder-a", Arch::Amd64, 4, 7200));
    fleet.send(request("holder-b", Arch::Amd64, 4, 7200));
    fleet.tick().await;
    let head = fleet.send(request("head", Arch::Amd64, 10, 600));
    fleet.advance_seconds(1);
    let small = fleet.send(request("small-heavy", Arch::Amd64, 2, 9000));
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(
        fleet.state(small),
        PassengerState::Running,
        "small heavy passenger {small} fits the room left over at the head start and must board"
    );
}

#[tokio::test]
#[ignore = "red until #980"]
async fn room_held_outside_the_depot_lets_small_passengers_run_at_first_then_only_what_fits_beside_the_head_978(
) {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    fleet.foreign(2).await;
    let head = fleet.send(request("head", Arch::Amd64, 15, 600));
    fleet.advance_seconds(60);
    let early = fleet.send(request("early", Arch::Amd64, 2, 300));
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(
        fleet.state(early),
        PassengerState::Running,
        "before the drain the bus still takes small passengers"
    );
    fleet.finish(early).await;
    fleet.advance_seconds(1900);
    let late = fleet.send(request("late", Arch::Amd64, 2, 300));
    fleet.tick().await;
    assert_eq!(
        fleet.state(late),
        PassengerState::Queued,
        "after 1800 s only passengers that fit beside head {head} may board, passenger {late} does not"
    );
}

#[tokio::test]
#[ignore = "red until #980"]
async fn a_normal_passenger_behind_a_stream_of_high_priority_ones_starts_within_an_hour_plus_two_bounds_978(
) {
    const MARGIN: u64 = 180;
    const STARVATION: u64 = 3600;
    let fleet = fleet(&[("mars", Arch::Amd64, 8)], "").await;
    let mut pending: Vec<(TicketId, u64)> = Vec::new();
    let mut running: Vec<(TicketId, u64)> = Vec::new();
    let mut normal: Option<TicketId> = None;
    let mut normal_started: Option<u64> = None;
    let limit = 1000 + STARVATION + 2 * (600 + MARGIN);
    let mut at = 0;
    while at <= limit + 600 {
        for (id, end) in running.clone() {
            if end <= at {
                fleet.finish(id).await;
                running.retain(|r| r.0 != id);
            }
        }
        if at % 400 == 0 {
            let mut wanted = request(&format!("high-{at}"), Arch::Amd64, 8, 600);
            wanted["priority"] = "high".into();
            pending.push((fleet.send(wanted), 600));
        }
        if at == 1000 {
            let id = fleet.send(request("normal", Arch::Amd64, 8, 600));
            normal = Some(id);
            pending.push((id, 300));
        }
        fleet.tick().await;
        for (id, run) in pending.clone() {
            if fleet.state(id) == PassengerState::Running {
                pending.retain(|p| p.0 != id);
                running.push((id, at + run));
                if Some(id) == normal {
                    normal_started = Some(at);
                }
            }
        }
        fleet.advance_seconds(100);
        at += 100;
    }
    assert!(
        matches!(normal_started, Some(s) if s <= limit),
        "normal passenger arrived at 1000 and had not started by {limit}, start {normal_started:?}"
    );
}

#[tokio::test]
#[ignore = "red until #980"]
async fn a_small_heavy_passenger_does_not_take_the_slot_the_heavy_head_needs_at_its_start_978() {
    let fleet = fleet(
        &[("mars", Arch::Amd64, 16)],
        "[buses.mars]\ndisk_slots = 3\n",
    )
    .await;
    let mut light = request("light", Arch::Amd64, 12, 600);
    light["profile"] = "docs".into();
    let light = fleet.send(light);
    let heavy_a = fleet.send(request("heavy-a", Arch::Amd64, 1, 7200));
    let heavy_b = fleet.send(request("heavy-b", Arch::Amd64, 1, 7200));
    fleet.tick().await;
    for holder in [light, heavy_a, heavy_b] {
        assert_eq!(fleet.state(holder), PassengerState::Running);
    }
    let head = fleet.send(request("head", Arch::Amd64, 10, 600));
    fleet.advance_seconds(1);
    let small = fleet.send(request("small-heavy", Arch::Amd64, 2, 9000));
    fleet.tick().await;
    assert_eq!(fleet.state(head), PassengerState::Queued);
    assert_eq!(
        fleet.state(small),
        PassengerState::Queued,
        "small heavy passenger {small} takes the last heavy slot that head {head} needs when it starts"
    );
}
