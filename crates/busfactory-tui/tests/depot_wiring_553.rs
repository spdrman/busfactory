mod common;

use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::{json, Value as Json};

const PASSENGER: &str = "019a0000-0000-7000-8000-000000000001";
const TRIP: &str = "019b0000-0000-7000-8000-000000000001";

fn rig() -> Rig {
    Rig::new(session(), (120, 40), Theme::recording())
}

fn register(passenger: &str, trip: &str, submitter: &str) -> Ask {
    Ask::DepotRegister {
        ticket: passenger.into(),
        trip: trip.into(),
        submitter: submitter.into(),
        profile: "unit-test".into(),
        argv: vec!["cargo".into(), "test".into()],
        workspace: "/work/app".into(),
    }
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    rx.try_recv().expect("every call is answered at once")
}

#[test]
fn j553_a_register_hands_the_session_a_passenger_to_follow_with_its_origin() {
    let mut r = rig();
    call(&mut r, register(PASSENGER, TRIP, "claude-a")).unwrap();
    let entries = r.ui.take_depot_registered();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].passenger.to_string(), PASSENGER);
    assert_eq!(entries[0].trip.to_string(), TRIP);
    assert_eq!(entries[0].origin, "claude-a");
    assert_eq!(entries[0].profile, "unit-test");
    assert_eq!(entries[0].argv, ["cargo", "test"]);
    assert!(r.ui.take_depot_registered().is_empty());
}

#[test]
fn j553_a_repeated_register_is_followed_once() {
    let mut r = rig();
    call(&mut r, register(PASSENGER, TRIP, "claude-a")).unwrap();
    call(&mut r, register(PASSENGER, TRIP, "someone-else")).unwrap();
    assert_eq!(r.ui.take_depot_registered().len(), 1);
}

#[test]
fn j553_an_id_that_is_not_a_depot_id_is_kept_but_not_followed() {
    let mut r = rig();
    let out = call(&mut r, register("passenger1", "a1", "claude-a")).unwrap();
    assert_eq!(out["accepted"], true);
    assert!(r.ui.take_depot_registered().is_empty());
}

#[test]
fn j553_status_lists_the_registered_passengers_tagged_depot() {
    let mut r = rig();
    call(&mut r, register(PASSENGER, TRIP, "claude-a")).unwrap();
    let out = call(&mut r, Ask::Status).unwrap();
    let passengers = out["depot_passengers"]
        .as_array()
        .expect("status has depot_passengers");
    assert_eq!(passengers.len(), 1, "{out}");
    assert_eq!(passengers[0]["tag"], "depot");
    assert_eq!(passengers[0]["ticket"], PASSENGER);
    assert_eq!(passengers[0]["submitter"], "claude-a");
}

#[test]
fn j553_status_has_an_empty_depot_list_before_any_register() {
    let mut r = rig();
    let out = call(&mut r, Ask::Status).unwrap();
    assert_eq!(out["depot_passengers"], json!([]));
}

#[test]
fn j553_the_log_row_for_a_register_is_tagged_depot() {
    let mut r = rig();
    call(&mut r, register(PASSENGER, TRIP, "claude-a")).unwrap();
    let out = call(
        &mut r,
        Ask::Transcript {
            shift: None,
            limit: None,
            since: None,
        },
    )
    .unwrap();
    let log = out["log"].to_string();
    assert!(log.contains("depot: registered ticket"), "{log}");
}
