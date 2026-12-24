use std::time::Duration;

use busfactory_depot::cli::Action;
use busfactory_depot::commands::run_with;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::{JobOutcome, JobRequest, JobState, OomEvidence, OutcomeKind};

fn request() -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["true"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 60,
        "idempotency_key": "k",
    }))
    .unwrap()
}

async fn settle(client: &FakeClient, job: busfactory_depot_core::JobId) {
    client.set_state(job, JobState::Collecting, None).unwrap();
    client
        .set_outcome(
            job,
            JobOutcome {
                outcome: OutcomeKind::Succeeded,
                command_exit_code: Some(0),
                error_code: None,
                message: None,
                oom: OomEvidence::None,
            },
        )
        .unwrap();
    client.set_state(job, JobState::Succeeded, None).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_wait_survives_a_coordinator_that_is_away_for_forty_five_seconds() {
    let client = FakeClient::default();
    let job = client.submit(&request()).await.unwrap().job_id;
    for state in [JobState::Submitted, JobState::Running] {
        client.set_state(job, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(45)).await;
        client.set_unavailable(false);
        settle(&client, job).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Wait {
                jobs: vec![job],
                any: false,
                all: false,
                timeout: None,
            },
            &config,
            &client,
            false,
            dir.path()
        ),
        away
    );
    assert_eq!(code, 0);
}

#[tokio::test(start_paused = true)]
async fn a_wait_gives_up_on_a_coordinator_that_stays_away_past_the_reconnect_window() {
    let client = FakeClient::default();
    let job = client.submit(&request()).await.unwrap().job_id;
    for state in [JobState::Submitted, JobState::Running] {
        client.set_state(job, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(300)).await;
        client.set_unavailable(false);
        settle(&client, job).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Wait {
                jobs: vec![job],
                any: false,
                all: false,
                timeout: None,
            },
            &config,
            &client,
            false,
            dir.path()
        ),
        away
    );
    assert_ne!(code, 0);
}

#[tokio::test(start_paused = true)]
async fn a_follow_survives_a_coordinator_that_is_away_for_forty_five_seconds() {
    let client = FakeClient::default();
    let job = client.submit(&request()).await.unwrap().job_id;
    for state in [JobState::Submitted, JobState::Running] {
        client.set_state(job, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(45)).await;
        client.set_unavailable(false);
        client.push_log(job, LogStream::Stdout, "late\n").unwrap();
        settle(&client, job).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Logs {
                job,
                follow: true,
                cursor: 0,
            },
            &config,
            &client,
            false,
            dir.path()
        ),
        away
    );
    assert_eq!(code, 0);
}
