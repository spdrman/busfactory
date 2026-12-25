#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::backend::BackendErrorKind;
use busfactory_depot_core::{PassengerRequest, PassengerState};
use rig::{request, rig_with, Rig, Trip};
use rusqlite::Connection;
use serde_json::{json, Value};

const KEY: &str = "feature-x";

async fn keyed_rig() -> Rig {
    rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
    })
    .await
}

fn keyed(id: &str, extra: Value) -> PassengerRequest {
    let mut body = serde_json::to_value(request(id, &[])).unwrap();
    body["cache_key"] = json!(KEY);
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn row(rig: &Rig) -> (String, i64, i64) {
    Connection::open(rig.dir.path().join("state").join("journal.sqlite"))
        .unwrap()
        .query_row(
            "SELECT state, strikes, generation FROM cache_keys WHERE key = ?1",
            [KEY],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

async fn ends_failing_with_a_report(rig: &Rig, a: &Trip, code: i32) {
    assert_eq!(rig.report(a, &a.exited(rig, code)).await, 200);
    rig.finish(a, code).await;
}

async fn ends_forced(rig: &Rig, id: &str) -> PassengerState {
    let a = rig.start(keyed(id, json!({}))).await;
    rig.clock.advance(2_500_000);
    rig.tick().await;
    rig.tick().await;
    rig.state(a.passenger)
}

#[tokio::test]
async fn a_command_that_fails_with_a_report_leaves_the_key_clean_697() {
    let rig = keyed_rig().await;
    let a = rig.start(keyed("one", json!({}))).await;
    ends_failing_with_a_report(&rig, &a, 1).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Failed);
    assert_eq!(row(&rig).0, "clean");
}

#[tokio::test]
async fn a_forced_stop_marks_the_key_dirty_697() {
    let rig = keyed_rig().await;
    assert_eq!(ends_forced(&rig, "one").await, PassengerState::TimedOut);
    assert_eq!(row(&rig).0, "dirty");
}

#[tokio::test]
async fn a_trip_that_ends_without_a_report_marks_the_key_dirty_697() {
    let rig = keyed_rig().await;
    let a = rig.start(keyed("one", json!({}))).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::OutcomeUnknown);
    assert_eq!(row(&rig).0, "dirty");
}

#[tokio::test]
async fn an_out_of_memory_kill_marks_the_key_dirty_even_with_a_report_697() {
    let rig = keyed_rig().await;
    let a = rig.start(keyed("one", json!({}))).await;
    let mut report = a.exited(&rig, 137);
    report.oom_killed = true;
    assert_eq!(rig.report(&a, &report).await, 200);
    rig.finish(&a, 137).await;
    assert_eq!(row(&rig).0, "dirty");
}

#[tokio::test]
async fn an_infrastructure_failure_marks_the_key_dirty_697() {
    let rig = keyed_rig().await;
    rig.backend.fail_next_create(BackendErrorKind::Rejected);
    let passenger = rig
        .coordinator
        .submit(&rig::operator(), &keyed("one", json!({})))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::InfrastructureFailed);
    assert_eq!(row(&rig).0, "dirty");
}

#[tokio::test]
async fn a_passenger_that_never_ran_leaves_the_key_as_it_was_697() {
    let rig = keyed_rig().await;
    let first = rig.start(keyed("one", json!({}))).await;
    let waiting = rig
        .coordinator
        .submit(
            &rig::operator(),
            &keyed("two", json!({"queue_timeout_seconds": 20})),
        )
        .unwrap()
        .ticket_id;
    rig.clock.advance(21_000);
    rig.tick().await;
    assert_eq!(rig.state(waiting), PassengerState::TimedOut);
    assert_eq!(row(&rig).0, "clean");
    assert_ne!(rig.state(first.passenger), PassengerState::TimedOut);
}

#[tokio::test]
async fn a_dirty_key_hands_its_strikes_to_the_next_runner_and_a_clean_end_clears_them_697() {
    let rig = keyed_rig().await;
    ends_forced(&rig, "one").await;
    let second = rig.start(keyed("two", json!({}))).await;
    assert_eq!(second.spec.env["DEPOT_KEEP_DIRTY"], "1");
    assert_eq!(second.spec.env["DEPOT_KEEP_STRIKES"], "1");
    rig.clock.advance(2_500_000);
    rig.tick().await;
    rig.tick().await;
    let third = rig.start(keyed("three", json!({}))).await;
    assert_eq!(third.spec.env["DEPOT_KEEP_STRIKES"], "2");
    assert_eq!(
        third.spec.env["DEPOT_KEEP_IMAGE"],
        format!("registry.local/depot-rust@sha256:{}", "a".repeat(64))
    );
    ends_failing_with_a_report(&rig, &third, 0).await;
    assert_eq!(row(&rig).0, "clean");
    assert_eq!(row(&rig).1, 0);
    let fourth = rig.start(keyed("four", json!({}))).await;
    assert!(!fourth.spec.env.contains_key("DEPOT_KEEP_DIRTY"));
    assert!(!fourth.spec.env.contains_key("DEPOT_KEEP_STRIKES"));
}

#[tokio::test]
async fn a_cache_reset_reaches_the_runner_and_needs_a_key_697() {
    let rig = keyed_rig().await;
    let a = rig.start(keyed("one", json!({"cache_reset": true}))).await;
    assert_eq!(a.spec.env["DEPOT_KEEP_RESET"], "1");
    ends_failing_with_a_report(&rig, &a, 0).await;
    let plain = rig.start(keyed("two", json!({}))).await;
    assert!(!plain.spec.env.contains_key("DEPOT_KEEP_RESET"));
    let mut body = serde_json::to_value(request("three", &[])).unwrap();
    body["cache_reset"] = json!(true);
    let unkeyed: PassengerRequest = serde_json::from_value(body).unwrap();
    assert!(unkeyed.check().is_err());
}

#[tokio::test]
async fn the_generation_the_runner_reports_is_kept_in_the_journal_697() {
    let rig = keyed_rig().await;
    let a = rig.start(keyed("one", json!({}))).await;
    assert_eq!(a.spec.env["DEPOT_KEEP_GENERATION"], "1");
    let mut report = serde_json::to_value(a.exited(&rig, 0)).unwrap();
    report["keep"] = json!({"start": "wiped", "generation": 3});
    let body = serde_json::to_vec(&report).unwrap();
    let url = format!("{}/report", a.base);
    let status = rig.send(reqwest::Method::POST, url, &a.token, body).await;
    assert_eq!(status, 200);
    rig.finish(&a, 0).await;
    assert_eq!(row(&rig).2, 3);
}
