#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli::{Action, DepotCli, YardAction};
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::{Availability, PassengerState, TicketId};
use clap::{CommandFactory, Parser};
use fleet_rig::{alice, fleet, size, Fleet};

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn maintain(now: bool) -> BusChange {
    BusChange {
        standing: Standing::Maintenance,
        why: "disk swap".into(),
        now,
    }
}

fn bus_of(fleet: &Fleet, passenger: TicketId) -> Option<String> {
    fleet
        .coordinator
        .status(&alice(), passenger)
        .unwrap()
        .trip
        .bus_id
}

fn standing_of(fleet: &Fleet, bus: &str) -> Standing {
    fleet
        .coordinator
        .roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(bus))
        .unwrap()
        .standing
}

async fn one_riding() -> (Fleet, TicketId) {
    let fleet = fleet(&[("w1", size(4, 8)), ("w2", size(2, 8))]);
    let riding = fleet.submit("riding", 3);
    let filler = fleet.submit("filler", 2);
    fleet.tick().await;
    assert_eq!(bus_of(&fleet, filler).as_deref(), Some("w2"));
    assert_eq!(fleet.state(riding), PassengerState::Running);
    assert_eq!(bus_of(&fleet, riding).as_deref(), Some("w1"));
    (fleet, riding)
}

#[tokio::test]
async fn maintain_keeps_the_label_while_a_passenger_rides_765() {
    let (fleet, riding) = one_riding().await;
    let still_riding = fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintain(false))
        .await
        .unwrap();
    assert_eq!(still_riding, 1);
    assert!(fleet.backend.labels_dropped().is_empty());
    fleet.tick().await;
    assert!(fleet.backend.labels_dropped().is_empty());
    assert_eq!(fleet.state(riding), PassengerState::Running);
    assert_eq!(standing_of(&fleet, "w1"), Standing::Maintenance);
}

#[tokio::test]
async fn a_draining_bus_takes_no_new_passenger_765() {
    let (fleet, _riding) = one_riding().await;
    fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintain(false))
        .await
        .unwrap();
    let next = fleet.submit("next", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(next), PassengerState::Queued);
    assert_eq!(bus_of(&fleet, next), None);
}

#[tokio::test]
async fn the_label_comes_off_when_the_last_passenger_has_settled_765() {
    let (fleet, riding) = one_riding().await;
    fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintain(false))
        .await
        .unwrap();
    fleet.finish(riding).await;
    assert_eq!(fleet.state(riding), PassengerState::Succeeded);
    assert_eq!(fleet.backend.labels_dropped(), ["w1"]);
    let kinds: Vec<String> = fleet
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert!(kinds.contains(&"bus_drained".to_owned()), "{kinds:?}");
}

#[tokio::test]
async fn the_label_is_dropped_once_even_if_the_bus_stays_idle_for_many_passes_765() {
    let (fleet, riding) = one_riding().await;
    fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintain(false))
        .await
        .unwrap();
    fleet.finish(riding).await;
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.backend.labels_dropped(), ["w1"]);
}

#[tokio::test]
async fn now_drops_the_label_at_once_with_the_passenger_riding_765() {
    let (fleet, _riding) = one_riding().await;
    fleet
        .coordinator
        .set_bus(&operator(), "w1", &maintain(true))
        .await
        .unwrap();
    assert_eq!(fleet.backend.labels_dropped(), ["w1"]);
}

#[tokio::test]
async fn an_idle_bus_goes_to_maintenance_at_once_765() {
    let fleet = fleet(&[("w1", size(4, 8)), ("w2", size(2, 8))]);
    let still_riding = fleet
        .coordinator
        .set_bus(&operator(), "w2", &maintain(false))
        .await
        .unwrap();
    assert_eq!(still_riding, 0);
    assert_eq!(fleet.backend.labels_dropped(), ["w2"]);
}

#[tokio::test]
async fn a_bus_that_lost_its_label_is_not_treated_as_gone_while_passengers_ride_765() {
    let (fleet, riding) = one_riding().await;
    fleet.backend.set_label_present("w1", false);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(riding), PassengerState::Running);
    let buses = fleet.coordinator.buses().await;
    assert!(buses.gone.is_empty(), "{:?}", buses.gone);
    assert!(buses
        .buses
        .iter()
        .any(|b| b.hostname == "w1" && b.availability == Availability::Ready));
}

#[test]
fn a_change_from_an_older_client_without_now_means_drain_765() {
    let old: BusChange =
        serde_json::from_str(r#"{"standing":"maintenance","why":"disk swap"}"#).unwrap();
    assert!(!old.now);
    let new = serde_json::to_value(maintain(true)).unwrap();
    assert_eq!(new["now"], true);
}

#[test]
fn yard_maintain_takes_now_and_the_help_says_which_is_the_default_765() {
    let cli = DepotCli::try_parse_from(["depot", "yard", "maintain", "MARS"]).unwrap();
    match cli.action {
        Some(Action::Yard(YardAction::Maintain { now, .. })) => assert!(!now),
        other => panic!("{other:?}"),
    }
    let cli = DepotCli::try_parse_from(["depot", "yard", "maintain", "MARS", "--now"]).unwrap();
    match cli.action {
        Some(Action::Yard(YardAction::Maintain { now, .. })) => assert!(now),
        other => panic!("{other:?}"),
    }
    let mut command = DepotCli::command();
    let yard = command.find_subcommand_mut("yard").unwrap();
    let maintain = yard.find_subcommand_mut("maintain").unwrap();
    let help = maintain.render_long_help().to_string();
    assert!(help.contains("--now"), "{help}");
    assert!(help.to_lowercase().contains("default"), "{help}");
    assert!(help.to_lowercase().contains("drain"), "{help}");
}
