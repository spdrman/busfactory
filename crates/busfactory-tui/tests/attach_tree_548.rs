use std::time::Duration;

mod common;

use busfactory_core::attach::{About, Attachments, Dispatch};
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::Value as Json;

fn rig() -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, false);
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
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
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

fn keyboard(r: &mut Rig, line: &str) -> String {
    remote::keyboard(
        line,
        &mut r.app,
        &mut r.ui,
        std::time::Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap()
    .unwrap()
}

fn attached(r: &mut Rig) {
    let event = Remote::Connected {
        client: "editor".into(),
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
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
            model: Some("opus-test".into()),
            capacity: Some(3),
        },
    )
    .unwrap();
    let log = log_text(r);
    let at = log.rfind("code ").unwrap() + 5;
    keyboard(r, &format!("/attach accept {}", &log[at..at + 4]));
    r.settle();
}

fn send(r: &mut Rig, name: &str) {
    let (reply, rx) = tokio::sync::oneshot::channel();
    std::mem::forget(rx);
    let d = Dispatch::Stop {
        name: name.into(),
        prompt: format!("do {name}"),
        within: Duration::from_secs(60),
        session: None,
        about: Some(About {
            journey: "run-01A".into(),
            route: "review".into(),
            stop: "s".into(),
        }),
        reply,
    };
    remote::route_stop(&mut r.app, &mut r.ui, d, &mut |app, m| app.step(m)).unwrap();
    r.settle();
}

#[test]
fn j548_the_status_answer_and_the_keyboard_show_a_lane_with_three_sub_drivers() {
    let mut r = rig();
    attached(&mut r);
    for name in ["scan", "lint", "types"] {
        send(&mut r, name);
    }
    let status = call(&mut r, Ask::AttachedJourneyStatus { journey: None }).unwrap();
    let subs = status["tree"][0]["lanes"][0]["sub_drivers"]
        .as_array()
        .unwrap();
    assert_eq!(subs.len(), 3);
    assert_eq!(status["tree"][0]["journey"], "run-01A");
    assert_eq!(subs[0]["driver"], "scan");

    let shown = keyboard(&mut r, "/attach tree");
    let lines: Vec<_> = shown.lines().collect();
    assert_eq!(lines.len(), 5, "{shown}");
    assert!(lines.iter().all(|l| l.contains("editor")), "{shown}");
    assert!(
        shown.contains("scan") && shown.contains("lint") && shown.contains("types"),
        "{shown}"
    );

    let pulled = call(&mut r, Ask::NextStop).unwrap();
    assert_eq!(pulled["stop"]["journey"], "run-01A");
    assert_eq!(pulled["stop"]["driver"], "scan");
    assert_eq!(
        pulled["status"][0]["lanes"][0]["sub_drivers"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}
