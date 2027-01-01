#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot_core::driver::{service_name, TaskState};
use busfactory_depot_core::PassengerState;
use busfactory_depot_core::TicketId;
use fleet_rig::{alice, fleet, size, Fleet};
use serde_json::Value;

async fn status_json(fleet: &Fleet) -> Value {
    serde_json::to_value(fleet.coordinator.fleet_status().await).unwrap()
}

async fn starting(fleet: &Fleet, key: &str) -> TicketId {
    let passenger = fleet.submit(key, 1);
    fleet.coordinator.reconcile().await.unwrap();
    fleet.backend.set_task(
        &service_name("local", passenger, 1),
        TaskState::Starting,
        None,
    );
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.state(passenger), PassengerState::Starting);
    passenger
}

#[tokio::test]
async fn a_cancel_whose_stop_never_confirms_keeps_its_wait_992() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let passenger = starting(&fleet, "stuck").await;
    fleet
        .backend
        .stick_removal(&service_name("local", passenger, 1));
    fleet.coordinator.cancel(&alice(), passenger).unwrap();
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.state(passenger), PassengerState::CancelRequested);
    fleet.clock.advance(30_000);
    let status = status_json(&fleet).await;
    assert_eq!(status["still_waiting"], 1, "cancel_requested {status}");
    assert_eq!(
        status["queue_wait_ms_hour"]["count"], 1,
        "cancel_requested {status}"
    );
    fleet.clock.advance(600_000);
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.state(passenger), PassengerState::Cancelled);
    let status = status_json(&fleet).await;
    assert_eq!(status["still_waiting"], 0, "settled {status}");
    assert_eq!(
        status["queue_wait_ms_day"]["count"], 1,
        "settled by settle_cancel {status}"
    );
}

#[tokio::test]
async fn a_cancel_from_starting_counts_one_wait_and_nobody_waiting_992() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let passenger = starting(&fleet, "plain").await;
    fleet.clock.advance(20_000);
    fleet.coordinator.cancel(&alice(), passenger).unwrap();
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Cancelled);
    let status = status_json(&fleet).await;
    assert_eq!(status["still_waiting"], 0, "{status}");
    assert_eq!(status["queue_wait_ms_day"]["count"], 1, "{status}");
    assert_eq!(status["requeue_wait_ms_day"]["count"], 0, "{status}");
}
