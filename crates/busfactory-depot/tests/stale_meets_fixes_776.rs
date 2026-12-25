#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot::auth::Principal;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::backend::Backend;
use busfactory_depot_core::PassengerState;
use fleet_rig::{fleet, size, GIB};

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn maintenance(now: bool) -> BusChange {
    BusChange {
        standing: Standing::Maintenance,
        why: "disk swap".into(),
        now,
    }
}

#[tokio::test]
async fn the_label_of_a_draining_bus_stays_while_a_list_older_than_its_create_hides_its_passenger_776(
) {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let riding = fleet.submit("riding", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(riding), PassengerState::Running);
    fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintenance(false))
        .await
        .unwrap();
    let name = fleet.backend.list_owned().await.unwrap()[0].name.clone();
    fleet.backend.remove(&name).await.unwrap();
    fleet.backend.set_not_yet_listed(&[&name]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(riding), PassengerState::Running);
    assert!(fleet.backend.labels_dropped().is_empty());
    fleet.backend.set_not_yet_listed(&[]);
    fleet.backend.set_stale_reads(&[("list services", 3_000)]);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(riding), PassengerState::OutcomeUnknown);
    assert_eq!(fleet.backend.labels_dropped(), ["w1"]);
}

#[tokio::test]
async fn a_bus_below_the_disk_floor_stays_held_on_a_stale_read_and_is_used_when_the_figures_recover_776(
) {
    let fleet = fleet(&[("w1", size(4, 8))]);
    fleet.coordinator.report_disk("w1", GIB, 100 * GIB);
    let passenger = fleet.submit("a", 1);
    fleet.backend.set_stale_reads(&[("list buses", 4_000)]);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 0);
    fleet.backend.set_stale_reads(&[]);
    fleet.clock.advance(5_000);
    fleet.coordinator.report_disk("w1", 50 * GIB, 100 * GIB);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.backend.creates(), 1);
}

#[tokio::test]
async fn nothing_is_judged_unschedulable_on_a_stale_bus_list_even_with_a_bus_in_maintenance_776() {
    let fleet = fleet(&[("small", size(5, 16)), ("mars", size(14, 64))]);
    fleet
        .coordinator
        .set_bus(&operator(), "mars", &maintenance(true))
        .await
        .unwrap();
    let fits_only_mars = fleet.submit("big", 10);
    let fits_nowhere = fleet.submit("huge", 16);
    fleet.backend.set_stale_reads(&[("list buses", 12_000)]);
    fleet.tick().await;
    assert_eq!(fleet.state(fits_only_mars), PassengerState::Queued);
    assert_eq!(fleet.state(fits_nowhere), PassengerState::Queued);
    fleet.backend.set_stale_reads(&[]);
    fleet.tick().await;
    assert_eq!(fleet.state(fits_only_mars), PassengerState::Queued);
    assert_eq!(fleet.state(fits_nowhere), PassengerState::Unschedulable);
}
