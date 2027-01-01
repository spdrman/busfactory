#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use busfactory_depot_core::driver::{service_name, TaskState};
use fleet_rig::{alice, fleet, request, size, Fleet};
use serde_json::Value;

const MINUTE: u64 = 60_000;

async fn status_json(fleet: &Fleet) -> Value {
    serde_json::to_value(fleet.coordinator.fleet_status().await).unwrap()
}

#[tokio::test]
async fn the_hours_p95_counts_the_passengers_still_waiting_992() {
    let fleet = fleet(&[("w1", size(22, 64))]);
    for n in 0..20 {
        fleet.submit(&format!("small{n}"), 1);
    }
    for n in 0..3 {
        fleet.submit(&format!("big{n}"), 3);
    }
    fleet.clock.advance(5_000);
    fleet.tick().await;
    fleet.clock.advance(50 * MINUTE);

    let status = status_json(&fleet).await;
    let hour = &status["queue_wait_spread_hour"];
    assert_eq!(hour["count"], 23, "{hour}");
    assert!(hour["p95"].as_u64().unwrap() >= 50 * MINUTE, "{hour}");
    assert_eq!(status["still_waiting"], 3, "{status}");
    let text = fleet.coordinator.fleet_status().await.render();
    assert!(text.contains("at least"), "{text}");
}

#[tokio::test]
async fn a_passenger_that_expired_in_the_queue_is_in_the_days_waits_992() {
    let fleet = fleet(&[("w1", size(1, 8))]);
    fleet.submit("blocker", 1);
    let mut impatient = request("impatient", 1);
    impatient.queue_timeout_seconds = Some(120);
    let expired = fleet
        .coordinator
        .submit(&alice(), &impatient)
        .unwrap()
        .ticket_id;
    fleet.tick().await;
    fleet.clock.advance(130_000);
    fleet.tick().await;
    assert_eq!(fleet.state(expired).as_str(), "timed_out");

    let status = status_json(&fleet).await;
    assert_eq!(status["queue_wait_ms_day"]["count"], 2, "{status}");
    assert_eq!(status["expired_day"], 1, "{status}");
    assert_eq!(status["still_waiting"], 0, "{status}");
}

#[tokio::test]
async fn a_retried_passenger_has_one_queue_wait_and_two_requeue_waits_992() {
    let fleet = fleet(&[("w1", size(1, 8))]);
    let passenger = fleet.submit("retried", 1);
    fleet.tick().await;
    for (trip, requeue_wait) in [(1, 20_000), (2, 30_000)] {
        fleet.clock.advance(10_000);
        fleet
            .backend
            .finish(&service_name("local", passenger, trip), 1);
        fleet.tick().await;
        fleet.coordinator.retry(&alice(), passenger, false).unwrap();
        fleet.clock.advance(requeue_wait);
        fleet.tick().await;
    }

    let status = status_json(&fleet).await;
    assert_eq!(status["queue_wait_ms_hour"]["count"], 1, "{status}");
    assert_eq!(status["requeue_wait_ms_hour"]["count"], 2, "{status}");
}

#[tokio::test]
async fn three_samples_print_the_count_and_no_percentile_992() {
    let fleet = fleet(&[("w1", size(8, 64))]);
    for n in 0..3 {
        fleet.submit(&format!("p{n}"), 1);
    }
    fleet.clock.advance(5_000);
    fleet.tick().await;

    let status = status_json(&fleet).await;
    let hour = &status["queue_wait_spread_hour"];
    assert_eq!(hour["count"], 3, "{hour}");
    assert!(hour["p50"].is_null(), "{hour}");
    assert!(hour["p95"].is_null(), "{hour}");
}

#[tokio::test]
async fn each_profile_has_its_own_queue_wait_992() {
    let fleet = fleet(&[]);
    let submit = |key: String, profile: &str| {
        let mut wanted = request(&key, 1);
        wanted.profile = Some(profile.into());
        fleet.coordinator.submit(&alice(), &wanted).unwrap();
    };
    for n in 0..6 {
        submit(format!("build{n}"), "build");
    }
    fleet.clock.advance(60 * MINUTE);
    fleet.backend.add_bus("w1", size(40, 64));
    for n in 0..20 {
        submit(format!("unit{n}"), "unit-test");
    }
    fleet.clock.advance(3_000);
    fleet.tick().await;

    let status = status_json(&fleet).await;
    let by_profile = &status["queue_wait_by_profile_hour"];
    assert_eq!(by_profile["build"]["count"], 6, "{status}");
    assert!(
        by_profile["build"]["p50"].as_u64().unwrap() >= 60 * MINUTE,
        "{status}"
    );
    assert_eq!(by_profile["unit-test"]["p50"], 3_000, "{status}");
    assert!(
        status["queue_wait_spread_hour"]["p50"].as_u64().unwrap() < MINUTE,
        "{status}"
    );
}

#[tokio::test]
async fn a_passenger_stuck_in_starting_is_still_waiting_992() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let passenger = fleet.submit("slow-start", 1);
    fleet.coordinator.reconcile().await.unwrap();
    fleet.backend.set_task(
        &service_name("local", passenger, 1),
        TaskState::Starting,
        None,
    );
    fleet.coordinator.reconcile().await.unwrap();
    assert_eq!(fleet.state(passenger).as_str(), "starting");
    fleet.clock.advance(30_000);

    let status = status_json(&fleet).await;
    assert_eq!(status["still_waiting"], 1, "{status}");
    assert_eq!(status["queue_wait_ms_hour"]["count"], 1, "{status}");
}
