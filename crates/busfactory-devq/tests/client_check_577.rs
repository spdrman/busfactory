use std::sync::Arc;
use std::time::Duration;

use busfactory_devq::connect::Check;
use busfactory_devq::executor::ClientCheck;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::api::ListQuery;
use busfactory_devq_core::state::JobState;
use busfactory_devq_core::worker::{Arch, Availability, Platform, WorkerInfo};
use busfactory_devq_core::ResourceRequest;

const CONFIG: &str = r#"
[client]
url = "https://127.0.0.1:1"
token_file = "/nonexistent/token"

[images.lab-arm64]
reference = "10.0.0.1:5000/devq/lab-arm64@sha256:0000000000000000000000000000000000000000000000000000000000000000"
platform = { arch = "arm64" }
"#;

fn worker(id: &str, host: &str, arch: Arch, eligible: bool, availability: Availability) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: host.into(),
        platform: Platform { arch },
        eligible,
        availability,
        total: ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 << 30 },
        reserved: None,
        observed_at_ms: 0,
    }
}

fn check(dir: &tempfile::TempDir, fake: Arc<FakeClient>) -> ClientCheck {
    let path = dir.path().join("devq.toml");
    std::fs::write(&path, CONFIG).unwrap();
    ClientCheck { config: path, connect: Box::new(move |_| Ok(fake.clone() as Arc<dyn DevqClient>)) }
}

fn fake() -> Arc<FakeClient> {
    let fake = Arc::new(FakeClient::new(DevqConfig::parse(CONFIG).unwrap()));
    fake.set_workers(vec![
        worker("w1", "node-a", Arch::Arm64, true, Availability::Ready),
        worker("w2", "node-b", Arch::Arm64, true, Availability::Ready),
        worker("w3", "node-c", Arch::Amd64, false, Availability::Ready),
        worker("w4", "node-d", Arch::Arm64, true, Availability::Draining),
    ]);
    fake
}

#[tokio::test]
async fn the_workers_it_offers_are_the_ready_eligible_ones_with_their_architecture() {
    let dir = tempfile::tempdir().unwrap();
    let got = check(&dir, fake()).workers().await.unwrap();
    assert_eq!(got, [("node-a".to_owned(), Arch::Arm64), ("node-b".to_owned(), Arch::Arm64)]);
}

#[tokio::test]
async fn a_throw_away_job_is_submitted_on_the_approved_image_and_the_answer_is_the_node_it_ran_on() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let runner = fake.clone();
    let finisher = tokio::spawn(async move {
        loop {
            let page = runner.list(&ListQuery::default()).await.unwrap();
            if let Some(job) = page.jobs.first() {
                let id = job.id;
                runner.set_worker(id, "w2").unwrap();
                for next in [JobState::Submitted, JobState::Starting, JobState::Running, JobState::Collecting, JobState::Succeeded] {
                    runner.set_state(id, next, None).unwrap();
                }
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let node = check(&dir, fake.clone()).probe(Arch::Arm64, "connect-test-1").await.unwrap();
    assert_eq!(node, "node-b");
    let id = finisher.await.unwrap();
    let sent = fake.status(id).await.unwrap().request;
    assert_eq!(sent.image, "lab-arm64");
    assert_eq!(sent.platform.arch, Arch::Arm64);
    assert_eq!(sent.idempotency_key, "connect-test-1");
    assert!(sent.snapshot.is_none());
}

#[tokio::test]
async fn an_architecture_with_no_approved_image_is_said_in_words_and_nothing_is_submitted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let why = check(&dir, fake.clone()).probe(Arch::Amd64, "k").await.unwrap_err();
    assert!(why.contains("amd64"), "{why}");
    assert!(fake.list(&ListQuery::default()).await.unwrap().jobs.is_empty());
}

#[tokio::test]
async fn a_job_that_does_not_succeed_is_an_error_naming_how_it_ended() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let runner = fake.clone();
    tokio::spawn(async move {
        loop {
            let page = runner.list(&ListQuery::default()).await.unwrap();
            if let Some(job) = page.jobs.first() {
                runner.cancel(job.id).await.unwrap();
                runner.set_state(job.id, JobState::Cancelled, None).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let why = check(&dir, fake).probe(Arch::Arm64, "k").await.unwrap_err();
    assert!(why.contains("cancelled"), "{why}");
}

#[tokio::test]
async fn a_pool_the_client_cannot_reach_fails_doctor_and_says_which_check() {
    let dir = tempfile::tempdir().unwrap();
    let why = check(&dir, fake()).doctor().await.unwrap_err();
    assert!(!why.is_empty());
}

#[tokio::test]
async fn a_coordinator_that_cannot_be_connected_to_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("devq.toml");
    std::fs::write(&path, CONFIG).unwrap();
    let broken = ClientCheck {
        config: path,
        connect: Box::new(|_| Err(busfactory_devq_core::DevqError::new(busfactory_devq_core::ErrorCode::ManagerUnavailable, "no route"))),
    };
    assert!(broken.workers().await.unwrap_err().contains("no route"));
}
