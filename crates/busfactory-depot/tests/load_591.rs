#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::commands::probe;
use busfactory_depot::swarm::not_taking_jobs;
use busfactory_depot_core::worker::NodeLoad;
use busfactory_depot_core::JobState;
use rig::{request, rig};

const BUSY: NodeLoad = NodeLoad {
    cpu_pct: 3,
    io_pct: 52,
    memory_pct: 1,
    load1_x100: 4900,
    cpu_busy_pct: None,
};
const CALM: NodeLoad = NodeLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
    cpu_busy_pct: None,
};

#[tokio::test]
async fn a_node_under_io_pressure_gets_no_new_job_and_says_why() {
    let rig = rig().await;
    rig.coordinator.report_load("w1", BUSY);
    let job = rig
        .coordinator
        .submit(&rig::operator(), &request("held", &[]))
        .unwrap()
        .job_id;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Queued);
    let reason = rig.status(job).reason.unwrap_or_default();
    assert!(reason.contains("held back"), "{reason}");
    let workers = rig.coordinator.workers().await.workers;
    assert_eq!(workers[0].held_back.as_deref(), Some("waits for disk (io pressure 52%)"));
    assert_eq!(workers[0].load, Some(BUSY));
}

#[tokio::test]
async fn the_job_goes_out_once_the_node_recovers() {
    let rig = rig().await;
    rig.coordinator.report_load("w1", BUSY);
    let job = rig
        .coordinator
        .submit(&rig::operator(), &request("later", &[]))
        .unwrap()
        .job_id;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Queued);
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Running);
    let workers = rig.coordinator.workers().await.workers;
    assert_eq!(workers[0].held_back, None);
}

#[tokio::test]
async fn a_reading_that_has_gone_stale_is_ignored() {
    let rig = rig().await;
    rig.coordinator.report_load("w1", BUSY);
    rig.clock.advance(5 * 60_000);
    let job = rig
        .coordinator
        .submit(&rig::operator(), &request("stale", &[]))
        .unwrap()
        .job_id;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(job), JobState::Running);
    assert_eq!(rig.coordinator.workers().await.workers[0].load, None);
}

#[tokio::test]
async fn a_probe_reports_its_nodes_load_over_http() {
    let rig = rig().await;
    rig.tick().await;
    rig.client().report_load("w1", &BUSY, None).await.unwrap();
    rig.tick().await;
    let workers = rig.coordinator.workers().await.workers;
    assert_eq!(workers[0].held_back.as_deref(), Some("waits for disk (io pressure 52%)"));
}

#[tokio::test]
async fn a_runner_token_cannot_report_load() {
    let rig = rig().await;
    let a = rig.start(request("r", &[])).await;
    let url = format!("{}/v1/workers/w1/load", rig.url);
    let status = rig
        .send(
            reqwest::Method::POST,
            url,
            &a.token,
            serde_json::to_vec(&BUSY).unwrap(),
        )
        .await;
    assert!(status.is_client_error(), "{status}");
}

#[test]
fn a_manager_that_does_not_take_jobs_says_so() {
    let reason = not_taking_jobs(false, true).unwrap();
    assert!(reason.contains("manager_takes_jobs"), "{reason}");
}

#[test]
fn every_other_node_takes_jobs() {
    assert_eq!(not_taking_jobs(false, false), None);
    assert_eq!(not_taking_jobs(true, true), None);
}

#[tokio::test]
async fn a_probe_reads_proc_and_reports_once() {
    let rig = rig().await;
    rig.tick().await;
    let proc = tempfile::tempdir().unwrap();
    std::fs::create_dir(proc.path().join("pressure")).unwrap();
    let busy = "some avg10=52.34 avg60=0.00 avg300=0.00 total=1\n";
    let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    std::fs::write(proc.path().join("pressure/io"), busy).unwrap();
    std::fs::write(proc.path().join("pressure/cpu"), calm).unwrap();
    std::fs::write(proc.path().join("pressure/memory"), calm).unwrap();
    std::fs::write(proc.path().join("loadavg"), "49.00 40.00 30.00 5/400 99\n").unwrap();
    let code = probe(&rig.client(), "w1", proc.path(), 10, true, None)
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(code, 0);
    let workers = rig.coordinator.workers().await.workers;
    assert_eq!(workers[0].held_back.as_deref(), Some("waits for disk (io pressure 52%)"));
    assert_eq!(workers[0].load.map(|l| l.load1_x100), Some(4900));
}

#[tokio::test]
async fn a_probe_without_proc_says_so() {
    let rig = rig().await;
    let nothing = tempfile::tempdir().unwrap();
    let error = probe(&rig.client(), "w1", nothing.path(), 10, true, None)
        .await
        .unwrap_err();
    assert!(error.message.contains("pressure"), "{}", error.message);
}
