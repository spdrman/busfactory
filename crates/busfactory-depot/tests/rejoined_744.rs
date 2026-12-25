#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot_core::BusInfo;
use fleet_rig::{fleet, size, Fleet};

const HOUR_MS: u64 = 3600 * 1000;

fn host(id: &str, hostname: &str) -> BusInfo {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "hostname": hostname,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 8u64 << 30},
        "reserved": null,
        "observed_at_ms": fleet_rig::START,
    }))
    .unwrap()
}

async fn step(fleet: &Fleet) {
    fleet.clock.advance(HOUR_MS);
    fleet.tick().await;
}

fn rejoins(fleet: &Fleet) -> Vec<busfactory_depot::audit::Entry> {
    fleet
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "bus_rejoined")
        .collect()
}

#[tokio::test]
async fn a_bus_that_rejoins_under_a_new_id_is_no_longer_listed_as_gone_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("old-id");
    step(&fleet).await;
    assert_eq!(fleet.coordinator.buses().await.gone.len(), 1);

    fleet.backend.add_bus_info(host("new-id", "MARS"));
    step(&fleet).await;
    let back = fleet.coordinator.buses().await;
    assert!(back.gone.is_empty(), "{:?}", back.gone);
    assert_eq!(back.buses.len(), 1);
}

#[tokio::test]
async fn the_rejoin_is_said_once_with_the_new_id_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("old-id");
    step(&fleet).await;
    fleet.backend.add_bus_info(host("new-id", "MARS"));
    step(&fleet).await;
    step(&fleet).await;
    step(&fleet).await;

    let said = rejoins(&fleet);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].subject, "MARS");
    assert_eq!(said[0].detail["old_id"], "old-id");
    assert_eq!(said[0].detail["new_id"], "new-id");
}

#[tokio::test]
async fn a_rejoined_bus_that_leaves_again_is_listed_once_under_its_latest_id_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("old-id");
    step(&fleet).await;
    fleet.backend.add_bus_info(host("new-id", "MARS"));
    step(&fleet).await;
    fleet.backend.remove_bus("new-id");
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "new-id");
    assert_eq!(later.gone[0].hostname, "MARS");
}

#[tokio::test]
async fn two_buses_that_share_a_hostname_are_not_a_rejoin_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("first", "colima"));
    fleet.backend.add_bus_info(host("second", "colima"));
    fleet.tick().await;
    fleet.backend.remove_bus("first");
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "first");
    assert!(rejoins(&fleet).is_empty());
}

#[tokio::test]
async fn one_rejoin_clears_one_gone_bus_of_a_shared_hostname_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("a", "colima"));
    fleet.backend.add_bus_info(host("b", "colima"));
    fleet.tick().await;
    fleet.backend.remove_bus("a");
    step(&fleet).await;
    fleet.backend.remove_bus("b");
    step(&fleet).await;
    assert_eq!(fleet.coordinator.buses().await.gone.len(), 2);
    fleet.backend.add_bus_info(host("c", "colima"));
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "a");
    assert_eq!(rejoins(&fleet).len(), 1);
}

#[tokio::test]
async fn a_bus_with_another_hostname_clears_nothing_744() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("old-id");
    step(&fleet).await;
    fleet.backend.add_bus_info(host("other-id", "HIGARA"));
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert_eq!(later.gone.len(), 1);
    assert_eq!(later.gone[0].hostname, "MARS");
    assert!(rejoins(&fleet).is_empty());
}

#[tokio::test]
async fn a_bus_that_returns_under_its_own_id_is_not_called_a_rejoin_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("same-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("same-id");
    step(&fleet).await;
    fleet.backend.add_bus_info(host("same-id", "MARS"));
    step(&fleet).await;

    assert!(fleet.coordinator.buses().await.gone.is_empty());
    assert!(rejoins(&fleet).is_empty());
}

#[tokio::test]
async fn a_bus_that_leaves_and_rejoins_between_two_looks_is_not_listed_as_gone_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet.backend.remove_bus("old-id");
    fleet.backend.add_bus_info(host("new-id", "MARS"));
    step(&fleet).await;

    assert!(fleet.coordinator.buses().await.gone.is_empty());
    let said = rejoins(&fleet);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].detail["old_id"], "old-id");
}

#[tokio::test]
async fn a_down_record_removed_after_the_host_rejoined_is_not_listed_as_gone_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("old-id", "MARS"));
    fleet.tick().await;
    fleet
        .backend
        .set_availability("old-id", busfactory_depot_core::Availability::Down);
    step(&fleet).await;
    fleet.backend.add_bus_info(host("new-id", "MARS"));
    step(&fleet).await;
    assert!(rejoins(&fleet).is_empty());
    fleet.backend.remove_bus("old-id");
    step(&fleet).await;
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert!(later.gone.is_empty(), "{:?}", later.gone);
    let said = rejoins(&fleet);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].detail["old_id"], "old-id");
    assert_eq!(said[0].detail["new_id"], "new-id");
}

#[tokio::test]
async fn a_newcomer_beside_two_live_buses_of_its_hostname_clears_nothing_744() {
    let fleet = fleet(&[]);
    fleet.backend.add_bus_info(host("first", "colima"));
    fleet.backend.add_bus_info(host("second", "colima"));
    fleet.tick().await;
    fleet.backend.add_bus_info(host("third", "colima"));
    step(&fleet).await;

    let later = fleet.coordinator.buses().await;
    assert_eq!(later.buses.len(), 3);
    assert!(later.gone.is_empty());
    assert!(rejoins(&fleet).is_empty());
}
