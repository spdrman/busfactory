#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot::auth::Principal;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::PassengerState;
use fleet_rig::{alice, fleet, size, Fleet};

async fn draining() -> (Fleet, busfactory_depot_core::TicketId) {
    let fleet = fleet(&[("w1", size(4, 8)), ("w2", size(2, 8))]);
    let riding = fleet.submit("riding", 3);
    fleet.tick().await;
    assert_eq!(fleet.state(riding), PassengerState::Running);
    let operator = Principal {
        name: "op".into(),
        operator: true,
    };
    let change = BusChange {
        standing: Standing::Maintenance,
        why: "disk swap".into(),
        now: false,
    };
    let still_riding = fleet
        .coordinator
        .set_bus(&operator, "w1", &change)
        .await
        .unwrap();
    assert_eq!(still_riding, 1);
    (fleet, riding)
}

#[tokio::test]
async fn a_passenger_that_only_fits_a_draining_bus_waits_and_names_it_766() {
    let (fleet, _riding) = draining().await;
    let waiting = fleet.submit("needs-w1", 4);
    fleet.tick().await;
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
    let reason = fleet
        .coordinator
        .status(&alice(), waiting)
        .unwrap()
        .reason
        .unwrap_or_default();
    assert!(reason.contains("waits for w1 (in maintenance"), "{reason}");
}

#[tokio::test]
async fn it_still_waits_after_the_last_rider_has_left_and_the_label_is_off_766() {
    let (fleet, riding) = draining().await;
    let waiting = fleet.submit("needs-w1", 4);
    fleet.tick().await;
    fleet.finish(riding).await;
    fleet.tick().await;
    assert_eq!(fleet.backend.labels_dropped(), ["w1"]);
    assert_eq!(fleet.state(waiting), PassengerState::Queued);
}
