//! #353: a route stop with `runtime = "attached"` reaches the attached driver through the same
//! pull as #322, on screen, tagged with the client, and the route hears how it ended. Nothing
//! changes in who accepts: the typed code is still the keyboard's.

use std::time::Duration;

mod common;

use busfactory_core::attach::{Attachments, Dispatch, StopState};
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::Value as Json;

fn rig(attach: bool) -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(attach, false);
    r
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.stop(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
}

fn send(r: &mut Rig, d: Dispatch) {
    remote::route_stop(&mut r.app, &mut r.ui, d, &mut |app, m| app.stop(m)).unwrap();
    r.settle();
}

fn log_text(r: &Rig) -> String {
    r.app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

fn attached(r: &mut Rig) {
    let event = Remote::Connected {
        client: "editor".into(),
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.stop(m)
    })
    .unwrap();
    call(
        r,
        Ask::Attach {
            claim: None,
            label: None,
            lineage: vec![],
            pid: Some(4123),
            cwd: None,
            requires: vec![],
            model: None,
            capacity: None,
        },
    )
    .unwrap();
    let log = log_text(r);
    let at = log.rfind("code ").unwrap() + 5;
    let line = format!("/attach accept {}", &log[at..at + 4]);
    remote::keyboard(
        &line,
        &mut r.app,
        &mut r.ui,
        std::time::Instant::now(),
        &mut |app, m| app.stop(m),
    )
    .unwrap()
    .unwrap();
    r.settle();
}

fn stop_ask(
    name: &str,
    prompt: &str,
) -> (
    Dispatch,
    tokio::sync::oneshot::Receiver<Result<busfactory_core::attach::StopEnd, String>>,
) {
    let (reply, rx) = tokio::sync::oneshot::channel();
    (
        Dispatch::Stop {
            name: name.into(),
            prompt: prompt.into(),
            within: Duration::from_secs(60),
            session: None,
            about: None,
            reply,
        },
        rx,
    )
}

#[test]
fn a_route_stop_is_pulled_answered_and_the_route_hears_it_with_a_tagged_log() {
    let mut r = rig(true);
    attached(&mut r);
    let (ask, mut ended) = stop_ask("plan", "Review what was found");
    send(&mut r, ask);
    assert!(log_text(&r).contains("route stop"), "{}", log_text(&r));
    assert!(
        ended.try_recv().is_err(),
        "the route waits for the driver"
    );
    let pulled = call(&mut r, Ask::NextStop).unwrap();
    assert!(pulled["stop"]["prompt"]
        .as_str()
        .unwrap()
        .contains("Review what was found"));
    let token = pulled["stop"]["token"].as_str().unwrap().to_owned();
    call(
        &mut r,
        Ask::StopResult {
            token,
            status: "done".into(),
            summary: "two findings".into(),
            usage: Default::default(),
        },
    )
    .unwrap();
    let end = ended.try_recv().expect("the route was told").unwrap();
    assert_eq!(end.state, StopState::Done);
    assert_eq!(end.summary, "two findings");
    assert!(r
        .app
        .store
        .log_rows(200)
        .iter()
        .any(|row| get(row, "via").and_then(as_str) == Some("mcp")));
}

#[test]
fn a_stop_is_refused_when_nobody_is_attached_or_the_session_did_not_opt_in() {
    for opted_in in [true, false] {
        let mut r = rig(opted_in);
        let (ask, mut ended) = stop_ask("plan", "x");
        send(&mut r, ask);
        let why = ended.try_recv().expect("answered at once").unwrap_err();
        assert!(why.contains("no attached session"), "{why}");
        assert!(r.ui.attach.stops().is_empty());
    }
}

#[test]
fn a_client_that_goes_away_ends_the_routes_stop() {
    let mut r = rig(true);
    attached(&mut r);
    let (ask, mut ended) = stop_ask("plan", "x");
    send(&mut r, ask);
    remote::handle(
        &mut r.app,
        &mut r.ui,
        Remote::Disconnected {
            client: "editor".into(),
        },
        false,
        &mut |app, m| app.stop(m),
    )
    .unwrap();
    assert_eq!(
        ended.try_recv().unwrap().unwrap().state,
        StopState::Unavailable
    );
}
