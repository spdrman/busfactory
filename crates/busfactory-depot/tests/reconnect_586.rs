use std::time::Duration;

use busfactory_depot::cli::Action;
use busfactory_depot::commands::run_with;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::{
    OomEvidence, OutcomeKind, PassengerOutcome, PassengerRequest, PassengerState,
};

fn request() -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["true"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 60,
        "idempotency_key": "k",
    }))
    .unwrap()
}

async fn settle(client: &FakeClient, passenger: busfactory_depot_core::TicketId) {
    client
        .set_state(passenger, PassengerState::Collecting, None)
        .unwrap();
    client
        .set_outcome(
            passenger,
            PassengerOutcome {
                outcome: OutcomeKind::Succeeded,
                command_exit_code: Some(0),
                error_code: None,
                message: None,
                oom: OomEvidence::None,
            },
        )
        .unwrap();
    client
        .set_state(passenger, PassengerState::Succeeded, None)
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_wait_survives_a_coordinator_that_is_away_for_forty_five_seconds() {
    let client = FakeClient::default();
    let passenger = client.submit(&request()).await.unwrap().ticket_id;
    for state in [PassengerState::Submitted, PassengerState::Running] {
        client.set_state(passenger, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(45)).await;
        client.set_unavailable(false);
        settle(&client, passenger).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Wait {
                passengers: vec![passenger],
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
    let passenger = client.submit(&request()).await.unwrap().ticket_id;
    for state in [PassengerState::Submitted, PassengerState::Running] {
        client.set_state(passenger, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(300)).await;
        client.set_unavailable(false);
        settle(&client, passenger).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Wait {
                passengers: vec![passenger],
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
    let passenger = client.submit(&request()).await.unwrap().ticket_id;
    for state in [PassengerState::Submitted, PassengerState::Running] {
        client.set_state(passenger, state, None).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let config = DepotConfig::default();
    let away = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        client.set_unavailable(true);
        tokio::time::sleep(Duration::from_secs(45)).await;
        client.set_unavailable(false);
        client
            .push_log(passenger, LogStream::Stdout, "late\n")
            .unwrap();
        settle(&client, passenger).await;
    };
    let (code, ()) = tokio::join!(
        run_with(
            Action::Logs {
                passenger,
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
