#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot_core::backend::TaskState;
use busfactory_depot_core::report::{FinalReport, LogChunk};
use busfactory_depot_core::{ErrorCode, PassengerState, OutcomeKind};
use hmac::{Hmac, Mac};
use reqwest::{Method, StatusCode};
use rig::{chunk, operator, request, rig, Trip, Rig};
use sha2::Sha256;

const SIX_HOURS_MS: u64 = 6 * 3_600_000;

fn signed(token: &str, report: &FinalReport) -> String {
    let json = serde_json::to_string(report).unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes()).unwrap();
    mac.update(json.as_bytes());
    let sig: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("depot-report {sig} {json}\n")
}

async fn logs_reply(
    rig: &Rig,
    a: &Trip,
    chunks: &[LogChunk],
) -> (StatusCode, serde_json::Value) {
    let response = rig
        .http
        .post(format!("{}/logs", a.base))
        .bearer_auth(&a.token)
        .header("depot-protocol", "3")
        .header("depot-protocol", "3")
        .body(serde_json::to_vec(chunks).unwrap())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

async fn stored(rig: &Rig, a: &Trip) -> String {
    let page = rig
        .coordinator
        .logs(&operator(), a.passenger, 0, 65536)
        .await
        .unwrap();
    page.chunks.iter().map(|c| c.data.as_str()).collect()
}

#[tokio::test]
async fn a_log_reply_carries_the_highest_stored_seq() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let (status, body) = logs_reply(&rig, &a, &[chunk(1, "a\n"), chunk(2, "b\n")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["stored_seq"], 2);
    let (_, body) = logs_reply(
        &rig,
        &a,
        &[chunk(1, "a\n"), chunk(2, "b\n"), chunk(3, "c\n")],
    )
    .await;
    assert_eq!(body["stored_seq"], 3);
    assert_eq!(stored(&rig, &a).await, "a\nb\nc\n");
}

#[tokio::test]
async fn a_batch_that_leaves_a_hole_is_answered_with_where_to_resend_from() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    logs_reply(&rig, &a, &[chunk(1, "a\n")]).await;
    let (status, body) = logs_reply(&rig, &a, &[chunk(3, "c\n"), chunk(4, "d\n")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["stored_seq"], 1);
    let (_, body) = logs_reply(
        &rig,
        &a,
        &[chunk(2, "b\n"), chunk(3, "c\n"), chunk(4, "d\n")],
    )
    .await;
    assert_eq!(body["stored_seq"], 4);
    assert_eq!(stored(&rig, &a).await, "a\nb\nc\nd\n");
}

#[tokio::test]
async fn five_minutes_without_a_coordinator_mid_run_lose_no_output() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    logs_reply(
        &rig,
        &a,
        &[chunk(1, "a\n"), chunk(2, "b\n"), chunk(3, "c\n")],
    )
    .await;
    rig.clock.advance(5 * 60_000);
    rig.tick().await;
    assert_eq!(rig.state(a.passenger), PassengerState::Running);
    let (_, body) = logs_reply(
        &rig,
        &a,
        &[
            chunk(1, "a\n"),
            chunk(2, "b\n"),
            chunk(3, "c\n"),
            chunk(4, "d\n"),
            chunk(5, "e\n"),
        ],
    )
    .await;
    assert_eq!(body["stored_seq"], 5);
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 5;
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    assert_eq!(stored(&rig, &a).await, "a\nb\nc\nd\ne\n");
}

#[tokio::test]
async fn a_container_that_ends_without_a_report_is_never_infrastructure_failed() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.finish(&a, 0).await;
    let status = rig.status(a.passenger);
    assert_eq!(status.state, PassengerState::OutcomeUnknown);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::Unknown);
    assert_eq!(outcome.error_code, Some(ErrorCode::RunnerReportMissing));
}

#[tokio::test]
async fn a_signed_report_line_in_the_engine_logs_settles_the_passenger() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.backend.push_log(&a.name, "building\n");
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 1;
    rig.backend.push_log(&a.name, &signed(&a.token, &report));
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);

    let b = rig.start(request("b", &[])).await;
    let mut report = b.exited(&rig, 3);
    report.last_log_seq = 0;
    rig.backend.push_log(&b.name, &signed(&b.token, &report));
    rig.finish(&b, 3).await;
    let status = rig.status(b.passenger);
    assert_eq!(status.state, PassengerState::Failed);
    assert_eq!(status.trip.outcome.unwrap().command_exit_code, Some(3));
}

#[tokio::test]
async fn a_line_signed_with_another_key_is_ignored() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let report = a.exited(&rig, 0);
    rig.backend
        .push_log(&a.name, &signed("not-this-trips-token", &report));
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn the_engine_logs_fill_the_gap_the_runner_left() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    logs_reply(&rig, &a, &[chunk(1, "a\n"), chunk(2, "b\n")]).await;
    for line in ["a\n", "b\n", "c\n", "d\n"] {
        rig.backend.push_log(&a.name, line);
    }
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 4;
    rig.backend.push_log(&a.name, &signed(&a.token, &report));
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    let page = rig
        .coordinator
        .logs(&operator(), a.passenger, 0, 65536)
        .await
        .unwrap();
    let text: String = page.chunks.iter().map(|c| c.data.as_str()).collect();
    assert_eq!(text, "a\nb\nc\nd\n");
    assert!(!page.truncated);
}

#[tokio::test]
async fn a_late_report_is_taken_within_the_grace_and_refused_after() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::OutcomeUnknown);
    assert_eq!(rig.report(&a, &a.exited(&rig, 0)).await, StatusCode::OK);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);

    let b = rig.start(request("b", &[])).await;
    rig.finish(&b, 0).await;
    assert_eq!(rig.state(b.passenger), PassengerState::OutcomeUnknown);
    rig.clock.advance(SIX_HOURS_MS + 60_000);
    rig.tick().await;
    assert_eq!(
        rig.report(&b, &b.exited(&rig, 0)).await,
        StatusCode::CONFLICT
    );
    assert_eq!(rig.state(b.passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn only_the_current_protocol_header_is_served_and_it_is_echoed() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let get = |version: Option<&'static str>| {
        let mut call = rig
            .http
            .request(Method::GET, format!("{}/manifest", a.base))
            .bearer_auth(&a.token);
        if let Some(version) = version {
            call = call.header("depot-protocol", version);
        }
        call.send()
    };
    let response = get(Some("3")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["depot-protocol"], "3");
    for version in [None, Some("1"), Some("2"), Some("4")] {
        let response = get(version).await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UPGRADE_REQUIRED,
            "{version:?}"
        );
        assert_eq!(response.headers()["depot-protocol"], "3");
    }
    let response = get(Some("zero")).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_old_runner_without_the_header_or_the_ack_still_works() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    assert_eq!(
        rig.logs(&a, &[chunk(1, "a\n"), chunk(2, "b\n")]).await,
        StatusCode::OK
    );
    assert_eq!(
        rig.logs(&a, &[chunk(1, "a\n"), chunk(2, "b\n")]).await,
        StatusCode::OK
    );
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 2;
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    assert_eq!(stored(&rig, &a).await, "a\nb\n");
}

#[tokio::test]
async fn a_stopping_coordinator_answers_503_with_retry_after() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.stop.notify_one();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let response = rig
        .http
        .get(format!("{}/manifest", a.base))
        .bearer_auth(&a.token)
        .header("depot-protocol", "3")
        .send()
        .await
        .expect("the listener answers while it drains");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let wait: u64 = response.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait >= 1);
}

#[tokio::test]
async fn a_task_lost_with_no_report_is_unknown_not_failed() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.backend.set_task(&a.name, TaskState::Orphaned, None);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(a.passenger), PassengerState::OutcomeUnknown);
}

#[tokio::test]
async fn a_recovered_success_line_survives_the_runner_leaving_with_205() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.backend.push_log(&a.name, "building\n");
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 1;
    rig.backend.push_log(&a.name, &signed(&a.token, &report));
    rig.finish(&a, 205).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
}

#[tokio::test]
async fn a_report_line_the_engine_cut_into_chunks_still_verifies() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let line = signed(&a.token, &a.exited(&rig, 0));
    let (head, tail) = line.split_at(line.len() / 2);
    rig.backend.push_log(&a.name, head);
    rig.backend.push_log(&a.name, tail);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
}

#[tokio::test]
async fn a_running_trip_past_its_timeout_is_settled_from_its_signed_line() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.backend
        .push_log(&a.name, &signed(&a.token, &a.exited(&rig, 0)));
    rig.clock.advance(2 * 3_600_000);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
}
