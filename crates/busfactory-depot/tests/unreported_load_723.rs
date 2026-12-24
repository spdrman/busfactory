#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::JobState;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::worker::NodeLoad;
use rig::{Rig, request, rig_with};

const CALM: NodeLoad = NodeLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
    cpu_busy_pct: None,
};

async fn capped_at_one() -> Rig {
    rig_with(|config, _| {
        config.pool = DepotConfig::parse("[pool]\nunreported_max_jobs = 1\n")
            .unwrap()
            .pool;
    })
    .await
}

fn submit(rig: &Rig, key: &str) -> busfactory_depot_core::JobId {
    rig.coordinator
        .submit(&rig::operator(), &request(key, &[]))
        .unwrap()
        .job_id
}

#[test]
fn issue_723_the_cap_is_a_pool_setting_that_refuses_zero() {
    let pool = DepotConfig::parse("[pool]\nunreported_max_jobs = 2\n")
        .unwrap()
        .pool;
    assert!(
        format!("{pool:?}").contains("unreported_max_jobs: Some(2)"),
        "{pool:?}"
    );
    let refused = DepotConfig::parse("[pool]\nunreported_max_jobs = 0\n")
        .unwrap_err()
        .to_string();
    assert!(refused.contains("unreported_max_jobs"), "{refused}");
}

#[tokio::test]
async fn issue_723_a_node_with_no_report_takes_one_job_and_the_next_waits() {
    let rig = capped_at_one().await;
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), JobState::Running);
    assert_eq!(rig.state(second), JobState::Queued);
    let reason = rig.status(second).reason.unwrap_or_default();
    assert!(reason.contains("no load report"), "{reason}");
}

#[tokio::test]
async fn issue_723_a_node_with_a_fresh_report_is_not_capped() {
    let rig = capped_at_one().await;
    rig.coordinator.report_load("w1", CALM);
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.clock.advance(11_000);
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), JobState::Running);
    assert_eq!(rig.state(second), JobState::Running);
}

#[tokio::test]
async fn issue_723_workers_say_why_a_silent_node_is_held() {
    let rig = capped_at_one().await;
    submit(&rig, "first-723");
    submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    let workers = rig.coordinator.workers().await.workers;
    let held = workers[0].held_back.clone().unwrap_or_default();
    assert!(held.contains("no load report"), "{held:?}");
}

#[tokio::test]
async fn issue_723_without_the_setting_a_silent_node_is_unlimited_as_before() {
    let rig = rig_with(|_, _| {}).await;
    let first = submit(&rig, "first-723");
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), JobState::Running);
    assert_eq!(rig.state(second), JobState::Running);
}

#[tokio::test]
async fn issue_723_a_node_whose_report_goes_stale_is_capped_until_it_reports_again() {
    let rig = capped_at_one().await;
    rig.coordinator.report_load("w1", CALM);
    let first = submit(&rig, "first-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), JobState::Running);
    rig.clock.advance(61_000);
    let second = submit(&rig, "second-723");
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), JobState::Running);
    assert_eq!(rig.state(second), JobState::Queued);
    let reason = rig.status(second).reason.unwrap_or_default();
    assert!(reason.contains("no load report"), "{reason}");
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(second), JobState::Running);
}
