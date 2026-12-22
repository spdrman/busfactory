//! #492: a pending accept request (an attach or a first panel) is kept for a grace time when its
//! client's connection closes, the pop-up says the client left, and the client is answered from the
//! same request when it asks again under the same name. A request nobody answered expires.

use std::time::{Duration, Instant};

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent};
use serde_json::Value as Json;

fn rig(attach: bool, present: bool) -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(attach, present);
    r
}

fn deliver(r: &mut Rig, event: Remote) {
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
}

fn call_as(r: &mut Rig, client: &str, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    deliver(
        r,
        Remote::Call {
            client: client.into(),
            ask,
            reply: tx,
        },
    );
    rx.try_recv().expect("every call is answered at once")
}

fn connect_as(r: &mut Rig, client: &str) {
    deliver(
        r,
        Remote::Connected {
            client: client.into(),
        },
    );
}

fn disconnect_as(r: &mut Rig, client: &str) {
    deliver(
        r,
        Remote::Disconnected {
            client: client.into(),
        },
    );
}

fn type_line(r: &mut Rig, line: &str) -> Result<String, String> {
    let out = remote::keyboard(
        line,
        &mut r.app,
        &mut r.ui,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .expect("an /attach line is the keyboard's");
    r.settle();
    out
}

fn keys(r: &mut Rig, codes: &[K]) {
    let events = codes
        .iter()
        .map(|k| Event::Key(KeyEvent::from(*k)))
        .collect();
    let mut input = busfactory_tui::input::Input::default();
    let mut ctrl_c = busfactory_tui::app::CtrlC::default();
    busfactory_tui::app::terminal_events(
        events,
        &mut r.app,
        &mut r.ui,
        &mut input,
        &mut ctrl_c,
        false,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap();
    r.settle();
}

fn attach_ask() -> Ask {
    Ask::Attach {
        claim: None,
        label: None,
        lineage: vec![],
        pid: Some(4123),
        cwd: Some("~/work/app".into()),
        requires: vec![],
        model: None,
        capacity: None,
    }
}

fn present_ask() -> Ask {
    Ask::Present {
        claim: None,
        flow: None,
        title: "the plan".into(),
        message: "three steps".into(),
        columns: vec![],
        rows: vec![],
    }
}

/// `ask` with the claim the client was given (or none: a process that only reuses the name).
fn claimed(mut ask: Ask, given: Option<&str>) -> Ask {
    if let Ask::Attach { claim, .. } | Ask::Present { claim, .. } = &mut ask {
        *claim = given.map(str::to_owned);
    }
    ask
}

fn stranger_attach() -> Ask {
    let Ask::Attach {
        label,
        lineage,
        cwd,
        requires,
        model,
        claim,
        capacity,
        ..
    } = attach_ask()
    else {
        unreachable!()
    };
    Ask::Attach {
        label,
        lineage,
        pid: Some(999),
        cwd,
        requires,
        model,
        claim,
        capacity,
    }
}

fn screen_code(r: &Rig) -> String {
    let log: String = r
        .app
        .store
        .log_rows(200)
        .iter()
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n");
    let at = log.rfind("code ").expect("a code on screen") + 5;
    log[at..at + 4].to_owned()
}

/// Types the code on screen into the pop-up and presses Enter.
fn accept_in_popup(r: &mut Rig) {
    let mut script: Vec<K> = screen_code(r).chars().map(K::Char).collect();
    script.push(K::Enter);
    keys(r, &script);
}

/// A client that asks and goes away at once, the way a one-call-per-process script does. What it
/// keeps is the claim the first answer gave it.
fn asks_and_leaves(r: &mut Rig, ask: Ask) -> Option<String> {
    connect_as(r, "probe");
    let out = call_as(r, "probe", ask).unwrap();
    assert_eq!(out["status"], "pending");
    disconnect_as(r, "probe");
    out["claim"].as_str().map(str::to_owned)
}

#[test]
fn j492_the_popup_stays_up_after_the_client_left_and_says_so() {
    for ask in [attach_ask(), present_ask()] {
        let mut r = rig(true, true);
        asks_and_leaves(&mut r, ask);
        let screen = r.text();
        assert!(
            screen.contains("Enter accepts"),
            "the request is kept: {screen}"
        );
        assert!(screen.contains("left before you answered"), "{screen}");
    }
}

#[test]
fn j492_an_attach_accepted_after_the_client_left_is_answered_when_it_asks_again() {
    let mut r = rig(true, false);
    let claim = asks_and_leaves(&mut r, attach_ask());
    accept_in_popup(&mut r);
    assert!(
        !r.text().contains("Enter accepts"),
        "the pop-up closes on Enter"
    );
    assert!(
        r.ui.attach.attached().is_none(),
        "nobody is connected to be attached"
    );
    connect_as(&mut r, "probe");
    let out = call_as(&mut r, "probe", claimed(attach_ask(), claim.as_deref())).unwrap();
    assert_eq!(out["status"], "attached", "{out}");
    assert!(out["client_token"].is_string(), "{out}");
    assert!(r.ui.attach.attached().is_some());
}

#[test]
fn j492_a_panel_accepted_after_the_client_left_shows_when_it_asks_again() {
    let mut r = rig(false, true);
    let claim = asks_and_leaves(&mut r, present_ask());
    accept_in_popup(&mut r);
    assert!(
        r.ui.presented.is_none(),
        "a panel never shows for a closed connection"
    );
    connect_as(&mut r, "probe");
    let out = call_as(&mut r, "probe", claimed(present_ask(), claim.as_deref())).unwrap();
    assert_eq!(out["status"], "shown", "{out}");
    assert!(out["client_token"].is_string(), "{out}");
}

#[test]
fn j492_the_typed_accept_works_after_the_client_left_too() {
    let mut r = rig(true, false);
    type_line(&mut r, "/attach popup off").unwrap();
    let claim = asks_and_leaves(&mut r, attach_ask());
    let code = screen_code(&r);
    type_line(&mut r, &format!("/attach accept {code}")).expect("not 'nothing is waiting'");
    connect_as(&mut r, "probe");
    assert_eq!(
        call_as(&mut r, "probe", claimed(attach_ask(), claim.as_deref())).unwrap()["status"],
        "attached"
    );
}

#[test]
fn j492_asking_again_before_the_answer_gets_the_same_request_and_code() {
    for ask in [attach_ask(), present_ask()] {
        let mut r = rig(true, true);
        let claim = asks_and_leaves(&mut r, ask.clone());
        let code = screen_code(&r);
        connect_as(&mut r, "probe");
        let out = call_as(&mut r, "probe", claimed(ask, claim.as_deref())).unwrap();
        assert_eq!(out["status"], "pending", "{out}");
        assert_eq!(r.ui.attach.waiting().expect("still waiting").code, code);
        assert!(
            !r.text().contains("left before you answered"),
            "it is back: {}",
            r.text()
        );
        accept_in_popup(&mut r);
        assert!(r.ui.attach.waiting().is_none());
    }
}

#[test]
fn j492_a_request_of_a_client_that_left_expires_after_the_grace_time() {
    let mut r = rig(true, false);
    asks_and_leaves(&mut r, attach_ask());
    let t0 = Instant::now();
    r.ui.attach.expire(t0 + Duration::from_secs(90));
    assert!(
        r.ui.attach.waiting().is_some(),
        "past the usual minute, still kept while the client is away"
    );
    r.ui.attach.expire(t0 + Duration::from_secs(150));
    assert!(
        r.ui.attach.waiting().is_none(),
        "expired after the grace time"
    );
    let code = "AAAA";
    assert!(type_line(&mut r, &format!("/attach accept {code}"))
        .unwrap_err()
        .contains("nothing is waiting"));
}

#[test]
fn j492_the_first_pending_answer_carries_a_claim_and_the_reask_does_not_repeat_it() {
    for ask in [attach_ask(), present_ask()] {
        let mut r = rig(true, true);
        let claim = asks_and_leaves(&mut r, ask.clone());
        let claim = claim.expect("the first answer carries a claim");
        assert!(claim.len() >= 32, "{claim}");
        assert!(
            !r.text().contains(&claim),
            "the claim is never on the screen"
        );
        connect_as(&mut r, "probe");
        let again = call_as(&mut r, "probe", claimed(ask, Some(&claim))).unwrap();
        assert!(again.get("claim").is_none(), "{again}");
    }
}

#[test]
fn j492_a_second_process_under_the_same_name_does_not_inherit_the_left_request() {
    for (ask, intruder) in [
        (attach_ask(), stranger_attach()),
        (present_ask(), present_ask()),
    ] {
        let mut r = rig(true, true);
        let claim = asks_and_leaves(&mut r, ask.clone());
        let code = screen_code(&r);
        connect_as(&mut r, "probe");
        let why = call_as(&mut r, "probe", intruder).unwrap_err();
        assert!(why.contains("busy"), "{why}");
        let waiting = r.ui.attach.waiting().expect("the request is still there");
        assert_eq!((waiting.code.as_str(), waiting.left), (code.as_str(), true));
        assert!(
            r.text().contains("left before you answered"),
            "it did not come back: {}",
            r.text()
        );
        if let Some(banner) =
            r.ui.attach
                .banner()
                .filter(|_| matches!(ask, Ask::Attach { .. }))
        {
            assert!(
                banner.contains("pid 4123") && !banner.contains("999"),
                "{banner}"
            );
        }
        let back = call_as(&mut r, "probe", claimed(ask, claim.as_deref())).unwrap();
        assert_eq!(back["status"], "pending", "the claimant still can: {back}");
        assert!(!r.ui.attach.waiting().unwrap().left);
    }
}

#[test]
fn j492_a_second_process_does_not_collect_what_was_accepted_while_the_client_was_away() {
    for (ask, intruder) in [
        (attach_ask(), stranger_attach()),
        (present_ask(), present_ask()),
    ] {
        let mut r = rig(true, true);
        asks_and_leaves(&mut r, ask);
        accept_in_popup(&mut r);
        connect_as(&mut r, "probe");
        let out = call_as(&mut r, "probe", intruder).unwrap();
        assert_eq!(
            out["status"], "pending",
            "it is asked like a stranger: {out}"
        );
        assert!(out.get("client_token").is_none(), "{out}");
        assert!(r.ui.attach.attached().is_none() && r.ui.presented.is_none());
        assert!(!r.ui.attach.presenting("probe"));
    }
}

#[test]
fn j492_an_accepted_grant_nobody_collects_expires() {
    for ask in [attach_ask(), present_ask()] {
        let mut r = rig(true, true);
        let claim = asks_and_leaves(&mut r, ask.clone());
        accept_in_popup(&mut r);
        let t0 = Instant::now();
        r.ui.attach.expire(t0 + Duration::from_secs(150));
        connect_as(&mut r, "probe");
        let out = call_as(&mut r, "probe", claimed(ask, claim.as_deref())).unwrap();
        assert_eq!(out["status"], "pending", "asked again, not attached: {out}");
        assert!(out.get("client_token").is_none(), "{out}");
    }
}
