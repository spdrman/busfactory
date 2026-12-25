mod common;

use std::sync::Arc;
use std::time::Duration;

use busfactory_core::*;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    DepotError, ErrorCode, PassengerState, PassengerStatus, TicketId, TripId,
};
use busfactory_tui::depot::{spawn, Update};
use busfactory_tui::depot_passengers::Entry;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;

fn entry(n: u32, origin: &str, profile: &str, argv: &[&str]) -> Entry {
    Entry {
        passenger: format!("019a000000007000800000000000{n:04}")
            .parse::<TicketId>()
            .unwrap(),
        trip: format!("019b000000007000800000000000{n:04}")
            .parse::<TripId>()
            .unwrap(),
        origin: origin.into(),
        profile: profile.into(),
        argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        workspace: "/work/busfactory".into(),
    }
}

fn status_of(e: &Entry, state: PassengerState, reason: Option<&str>) -> PassengerStatus {
    let client = FakeClient::default();
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: e.argv.clone(),
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let mut status = submitted_status(&client, request);
    status.id = e.passenger;
    status.trip.id = e.trip;
    status.state = state;
    status.trip.state = state;
    status.reason = reason.map(str::to_owned);
    status
}

fn submitted_status(
    client: &FakeClient,
    request: busfactory_depot_core::PassengerRequest,
) -> PassengerStatus {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let id = client.submit(&request).await.unwrap().ticket_id;
        client.status(id).await.unwrap()
    })
}

fn open(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0 - 120_000);
    r
}

fn register(r: &mut Rig, e: Entry, state: PassengerState, reason: Option<&str>, at: u64) {
    r.ui.depot.tick(at);
    r.ui.depot.apply(Update::Registered(e.clone()));
    r.ui.depot.apply(Update::Followed(
        e.passenger,
        Ok(Box::new(status_of(&e, state, reason))),
    ));
    r.settle();
}

fn three(r: &mut Rig) {
    register(
        r,
        entry(
            1,
            "claude-code",
            "unit-test",
            &["cargo", "test", "-p", "busfactory-tui"],
        ),
        PassengerState::Queued,
        None,
        T0 - 90_000,
    );
    register(
        r,
        entry(
            2,
            "ci-shell",
            "release-build",
            &["cargo", "build", "--release"],
        ),
        PassengerState::Running,
        None,
        T0 - 600_000 + 570_000,
    );
    register(
        r,
        entry(3, "claude-code", "lint", &["cargo", "clippy"]),
        PassengerState::Failed,
        Some("exit status 101"),
        T0 - 30_000,
    );
    r.ui.depot.tick(T0);
    r.settle();
}

fn luggage(r: &Rig, name: &str) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &r.text());
}

#[test]
fn a_list_with_one_queued_one_running_and_one_failed_passenger() {
    let mut r = open((110, 32));
    three(&mut r);
    luggage(&r, "depot_553_three");
}

#[test]
fn each_row_shows_id_origin_profile_command_state_and_time_in_state() {
    let mut r = open((110, 32));
    three(&mut r);
    let text = r.text();
    for want in [
        "00000001",
        "claude-code",
        "unit-test",
        "cargo test -p busfactory-tui",
        "queued",
        "1m",
        "00000002",
        "ci-shell",
        "release-build",
        "running",
        "00000003",
        "lint",
        "failed",
        "30s",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn a_row_moves_from_queued_to_running_to_done_on_screen() {
    let mut r = open((110, 32));
    let e = entry(7, "claude-code", "unit-test", &["cargo", "test"]);
    register(&mut r, e.clone(), PassengerState::Queued, None, T0 - 60_000);
    assert!(r.text().contains("queued"));
    for (state, at) in [
        (PassengerState::Running, T0 - 30_000),
        (PassengerState::Succeeded, T0 - 5_000),
    ] {
        r.ui.depot.tick(at);
        r.ui.depot.apply(Update::Followed(
            e.passenger,
            Ok(Box::new(status_of(&e, state, None))),
        ));
        r.settle();
        assert!(r.text().contains(state.as_str()), "{}", r.text());
        assert_eq!(r.text().matches("00000007").count(), 1);
    }
    assert!(!r.text().contains("queued"));
}

#[test]
fn a_repeated_register_for_the_same_passenger_is_one_row() {
    let mut r = open((110, 32));
    let e = entry(4, "claude-code", "unit-test", &["cargo", "test"]);
    register(
        &mut r,
        e.clone(),
        PassengerState::Running,
        None,
        T0 - 10_000,
    );
    r.ui.depot.apply(Update::Registered(e));
    r.settle();
    assert_eq!(r.text().matches("00000004").count(), 1, "{}", r.text());
}

#[test]
fn an_ended_passenger_keeps_its_row_until_it_is_cleared() {
    let mut r = open((110, 32));
    three(&mut r);
    r.ui.depot.tick(T0 + 3_600_000);
    r.settle();
    assert!(r.text().contains("00000003"));
    r.ui.depot.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('c'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    r.settle();
    let text = r.text();
    assert!(!text.contains("00000003"), "{text}");
    assert!(
        text.contains("00000001") && text.contains("00000002"),
        "{text}"
    );
}

#[test]
fn a_lost_coordinator_is_said_on_the_row_and_the_state_stays() {
    let mut r = open((110, 32));
    let e = entry(5, "claude-code", "unit-test", &["cargo", "test"]);
    register(
        &mut r,
        e.clone(),
        PassengerState::Running,
        None,
        T0 - 10_000,
    );
    r.ui.depot.apply(Update::Followed(
        e.passenger,
        Err(DepotError::new(
            ErrorCode::CoordinatorUnavailable,
            "fleet unreachable",
        )),
    ));
    r.settle();
    let text = r.text();
    assert!(
        text.contains("running") && text.contains("fleet unreachable"),
        "{text}"
    );
}

async fn next_state(link: &mut busfactory_tui::depot::Link) -> PassengerState {
    let fut = async {
        loop {
            match link.updates.recv().await {
                Some(Update::Followed(_, Ok(s))) => return s.state,
                Some(_) => continue,
                None => panic!("the follower stopped"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap()
}

#[test]
fn a_registered_passenger_is_followed_to_its_end_with_nobody_else_connected() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let client = Arc::new(FakeClient::default());
        let request = DepotConfig::default()
            .request(PassengerSpec {
                argv: vec!["cargo".into(), "test".into()],
                cpu: Some("2".into()),
                memory: Some("4GiB".into()),
                ..PassengerSpec::default()
            })
            .unwrap();
        let sub = client.submit(&request).await.unwrap();
        let mut e = entry(9, "short-lived-shell", "unit-test", &["cargo", "test"]);
        e.passenger = sub.ticket_id;
        e.trip = client.status(sub.ticket_id).await.unwrap().trip.id;

        let mut link = spawn(client.clone(), Duration::from_secs(2));
        link.register(e.clone());
        drop(e);

        let mut seen = vec![next_state(&mut link).await];
        client
            .set_state(sub.ticket_id, PassengerState::Submitted, None)
            .unwrap();
        client
            .set_state(sub.ticket_id, PassengerState::Running, None)
            .unwrap();
        while seen.last() != Some(&PassengerState::Running) {
            seen.push(next_state(&mut link).await);
        }
        client
            .set_state(sub.ticket_id, PassengerState::Collecting, None)
            .unwrap();
        client
            .set_state(sub.ticket_id, PassengerState::Succeeded, None)
            .unwrap();
        while seen.last() != Some(&PassengerState::Succeeded) {
            seen.push(next_state(&mut link).await);
        }
        assert_eq!(seen.first(), Some(&PassengerState::Queued));
        assert_eq!(seen.last(), Some(&PassengerState::Succeeded));
    });
}

fn press(r: &mut Rig, code: K) {
    busfactory_tui::app::terminal_events(
        vec![crossterm::event::Event::Key(
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
        )],
        &mut r.app,
        &mut r.ui,
        &mut r.input,
        &mut busfactory_tui::app::CtrlC::default(),
        false,
        std::time::Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap();
    r.settle();
}

fn told(r: &mut Rig, n: u32) -> Result<serde_json::Value, String> {
    let e = entry(n, "claude-code", "unit-test", &["cargo", "test"]);
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    let ask = busfactory_core::remote::Ask::DepotRegister {
        ticket: e.passenger.to_string(),
        trip: e.trip.to_string(),
        submitter: e.origin,
        profile: e.profile,
        argv: e.argv,
        workspace: e.workspace,
    };
    let call = busfactory_core::remote::Remote::Call {
        client: "editor".into(),
        ask,
        reply,
    };
    busfactory_tui::remote::handle(&mut r.app, &mut r.ui, call, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    rx.try_recv().unwrap()
}

#[test]
fn clearing_the_ended_passengers_frees_their_place_in_the_session_table() {
    let mut r = open((110, 32));
    for n in 0..256 {
        told(&mut r, n).unwrap();
    }
    for e in r.ui.take_depot_registered() {
        r.ui.depot.apply(Update::Registered(e.clone()));
        r.ui.depot.apply(Update::Followed(
            e.passenger,
            Ok(Box::new(status_of(&e, PassengerState::Succeeded, None))),
        ));
    }
    assert!(told(&mut r, 300).is_err(), "the table is full");
    press(&mut r, K::Char('c'));
    assert!(!r.text().contains("shell passengers"), "{}", r.text());
    assert!(
        r.ui.depot_passengers.is_empty(),
        "{:?}",
        r.ui.depot_passengers.keys().collect::<Vec<_>>()
    );
    assert_eq!(told(&mut r, 300).unwrap()["accepted"], true);
}
