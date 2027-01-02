#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot_core::api::CLIENT_VERSION;
use fleet_rig::{fleet, size};

#[tokio::test]
async fn the_coordinator_reports_the_version_it_was_built_as_in_status_and_queue_1041() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let status = fleet.coordinator.fleet_status().await;
    assert_eq!(status.coordinator_version.as_deref(), Some(CLIENT_VERSION));
    let queue = fleet.coordinator.queue().await.unwrap();
    assert_eq!(queue.coordinator_version.as_deref(), Some(CLIENT_VERSION));
}
