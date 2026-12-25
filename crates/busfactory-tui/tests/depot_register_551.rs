mod common;

use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::{json, Value as Json};

fn rig() -> Rig {
    Rig::new(session(), (120, 40), Theme::recording())
}

fn register(passenger: &str, submitter: &str) -> Ask {
    Ask::DepotRegister {
        passenger: passenger.into(),
        trip: "a1".into(),
        submitter: submitter.into(),
        profile: "rust".into(),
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
fn j551_a_register_is_accepted_and_kept_under_its_ticket_id() {
    let mut r = rig();
    let out = call(&mut r, register("passenger1", "claude-a")).unwrap();
    assert_eq!(out["accepted"], true, "{out}");
    assert_eq!(out["duplicate"], false, "{out}");
    assert_eq!(out["entry"]["passenger"], "passenger1");
    assert_eq!(out["entry"]["trip"], "a1");
    assert_eq!(out["entry"]["submitter"], "claude-a");
    assert_eq!(out["entry"]["profile"], "rust");
    assert_eq!(out["entry"]["argv"], json!(["cargo", "test"]));
    assert_eq!(out["entry"]["workspace"], "/work/app");
    assert_eq!(r.ui.depot_passengers.len(), 1);
    assert_eq!(r.ui.depot_passengers["passenger1"], out["entry"]);
}

#[test]
fn j551_a_repeated_register_for_the_same_passenger_returns_the_existing_entry() {
    let mut r = rig();
    let first = call(&mut r, register("passenger1", "claude-a")).unwrap();
    let again = call(&mut r, register("passenger1", "someone-else")).unwrap();
    assert_eq!(again["accepted"], true, "{again}");
    assert_eq!(again["duplicate"], true, "{again}");
    assert_eq!(again["entry"], first["entry"]);
    assert_eq!(again["entry"]["submitter"], "claude-a");
    assert_eq!(r.ui.depot_passengers.len(), 1);
    call(&mut r, register("passenger2", "claude-a")).unwrap();
    assert_eq!(r.ui.depot_passengers.len(), 2);
}

#[test]
fn j551_the_answer_has_the_documented_shape() {
    let mut r = rig();
    let out = call(&mut r, register("passenger1", "claude-a")).unwrap();
    let mut keys: Vec<_> = out.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["accepted", "duplicate", "entry"]);
    let mut keys: Vec<_> = out["entry"].as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "argv",
            "trip",
            "passenger",
            "profile",
            "submitter",
            "workspace"
        ]
    );
}

#[test]
fn j551_the_table_is_capped_and_a_known_passenger_still_answers_when_it_is_full() {
    let mut r = rig();
    for i in 0..256 {
        call(&mut r, register(&format!("passenger{i}"), "claude-a")).unwrap();
    }
    let full = call(&mut r, register("one-more", "claude-a"));
    assert!(full.is_err(), "{full:?}");
    assert_eq!(r.ui.depot_passengers.len(), 256);
    let known = call(&mut r, register("passenger0", "claude-a")).unwrap();
    assert_eq!(known["duplicate"], true);
}
