#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::PassengerState;
use reqwest::StatusCode;
use rig::{request, rig};

#[tokio::test]
async fn issue_700_a_reported_passenger_does_not_read_running_while_its_container_lingers() {
    let rig = rig().await;
    let a = rig.start(request("wedged-700", &[])).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Running);
    assert_eq!(rig.report(&a, &a.exited(&rig, 0)).await, StatusCode::OK);
    rig.tick().await;
    let status = rig.status(a.passenger);
    assert_eq!(
        status.state,
        PassengerState::Collecting,
        "the runner said the command ended, so the passenger must stop reading running while its container lingers"
    );
    let reason = status.reason.unwrap_or_default();
    assert!(reason.contains("command ended"), "{reason}");
}

#[tokio::test]
async fn issue_700_a_reported_passenger_settles_with_the_reported_exit_after_the_settle_wait() {
    let rig = rig().await;
    let a = rig.start(request("settles-700", &[])).await;
    assert_eq!(rig.report(&a, &a.exited(&rig, 3)).await, StatusCode::OK);
    rig.tick().await;
    rig.clock.advance(121_000);
    rig.tick().await;
    rig.tick().await;
    let status = rig.status(a.passenger);
    assert_eq!(
        status.state,
        PassengerState::Failed,
        "a container that outlives the settle wait after its report must not hold the passenger"
    );
    assert_eq!(status.trip.outcome.unwrap().command_exit_code, Some(3));
    assert!(!rig.backend.has_service(&a.name));
}

#[tokio::test]
async fn issue_700_a_settled_passenger_whose_container_will_not_stop_names_the_leftover() {
    let rig = rig().await;
    let a = rig.start(request("leftover-700", &[])).await;
    rig.backend.stick_removal(&a.name);
    assert_eq!(rig.report(&a, &a.exited(&rig, 0)).await, StatusCode::OK);
    rig.tick().await;
    rig.clock.advance(121_000);
    rig.tick().await;
    rig.tick().await;
    rig.clock.advance(121_000);
    rig.tick().await;
    rig.tick().await;
    let status = rig.status(a.passenger);
    assert_eq!(
        status.state,
        PassengerState::Succeeded,
        "a stop that never confirms must not keep a reported passenger from settling"
    );
    assert_eq!(status.trip.outcome.unwrap().command_exit_code, Some(0));
    let reason = status.reason.unwrap_or_default();
    assert!(
        reason.contains(&format!(
            "check bus w1 for a leftover container of {}",
            a.name
        )),
        "{reason}"
    );
}
