mod common;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{PassengerState, PassengerStatus, TicketId, TripId};
use busfactory_tui::depot::Update;
use busfactory_tui::depot_passengers::Entry;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;

fn entry(n: u32, argv: &[&str]) -> Entry {
    Entry {
        passenger: format!("019a000000007000800000000000{n:04}")
            .parse::<TicketId>()
            .unwrap(),
        trip: format!("019b000000007000800000000000{n:04}")
            .parse::<TripId>()
            .unwrap(),
        origin: "claude-code".into(),
        profile: "unit-test".into(),
        argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        workspace: "/work/busfactory".into(),
    }
}

fn status_of(e: &Entry) -> PassengerStatus {
    let client = FakeClient::default();
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: e.argv.clone(),
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let id = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async { client.submit(&request).await.unwrap().ticket_id });
    let mut status = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(client.status(id))
        .unwrap();
    status.id = e.passenger;
    status.trip.id = e.trip;
    status.state = PassengerState::Queued;
    status.trip.state = PassengerState::Queued;
    status
}

fn with_repo(status: PassengerStatus, repo: &str) -> PassengerStatus {
    let mut value = serde_json::to_value(status).unwrap();
    value["git_repo"] = repo.into();
    serde_json::from_value(value).unwrap()
}

fn open(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0 - 120_000);
    r
}

#[test]
fn each_row_of_the_depot_table_names_the_repo_of_its_job_1023() {
    let mut r = open((110, 32));
    let e = entry(1, &["cargo", "test", "-p", "busfactory-tui"]);
    let status = with_repo(status_of(&e), "spdrman/busfactory");
    r.ui.depot.tick(T0 - 90_000);
    r.ui.depot.apply(Update::Registered(e.clone()));
    r.ui.depot
        .apply(Update::Followed(e.passenger, Ok(Box::new(status))));
    r.ui.depot.tick(T0);
    r.settle();
    let text = r.text();
    assert!(text.contains("repo"), "{text}");
    assert!(text.contains("spdrman/busfactory"), "{text}");
}

#[test]
fn a_row_without_a_repo_renders_blank_not_none_1023() {
    let mut r = open((110, 32));
    let e = entry(2, &["cargo", "test"]);
    r.ui.depot.tick(T0 - 90_000);
    r.ui.depot.apply(Update::Registered(e.clone()));
    r.ui.depot
        .apply(Update::Followed(e.passenger, Ok(Box::new(status_of(&e)))));
    r.ui.depot.tick(T0);
    r.settle();
    let text = r.text();
    assert!(text.contains("00000002"), "{text}");
    assert!(!text.contains("None"), "{text}");
}
