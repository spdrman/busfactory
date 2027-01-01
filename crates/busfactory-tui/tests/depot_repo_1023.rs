mod common;

use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{PassengerState, PassengerStatus, TicketId};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;
const WAIT: &str = "number 1 in the queue, waiting for room on a bus; cpu (wants 2, free 1)";

fn status(n: u32, repo: Option<&str>) -> PassengerStatus {
    let client = FakeClient::default();
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), "test".into()],
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let id = rt.block_on(client.submit(&request)).unwrap().ticket_id;
    let mut status = rt.block_on(client.status(id)).unwrap();
    status.id = format!("019a000000007000800000000000{n:04}")
        .parse::<TicketId>()
        .unwrap();
    status.state = PassengerState::Queued;
    status.trip.state = PassengerState::Queued;
    status.git_repo = repo.map(str::to_owned);
    status
}

fn waiting(n: u32, repo: &str) -> PassengerStatus {
    let mut status = status(n, Some(repo));
    status.reason = Some(WAIT.to_owned());
    status
}

fn open(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0);
    r
}

fn show(r: &mut Rig, passengers: Vec<PassengerStatus>) {
    r.ui.depot.apply(Update::Fleet(Ok(DepotView {
        passengers,
        more: false,
        buses: BusesResponse {
            observed_at_ms: T0,
            backend_healthy: true,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    })));
    r.settle();
}

fn row_of<'a>(text: &'a str, id_tail: &str) -> &'a str {
    text.lines()
        .find(|l| l.contains(id_tail))
        .unwrap_or_else(|| panic!("no row for {id_tail}:\n{text}"))
}

#[test]
fn a_repo_on_a_120_column_screen_shares_the_row_with_the_wait_reason_1023() {
    let mut r = open((120, 40));
    show(&mut r, vec![waiting(1, "spdrman/busfactory")]);
    let text = r.text();
    assert!(row_of(&text, "00000001").contains("spdrman/"), "{text}");
    assert!(row_of(&text, "00000001").contains("(waiting"), "{text}");
    assert!(text.contains(", repo spdrman/busfactory"), "{text}");
}

#[test]
fn a_wide_screen_shows_the_repo_and_the_resources_columns_side_by_side_1023() {
    let mut r = open((160, 40));
    show(&mut r, vec![waiting(1, "spdrman/busfactory")]);
    let text = r.text();
    assert!(text.contains("repo"), "{text}");
    assert!(text.contains("cpu/memory"), "{text}");
    assert!(
        row_of(&text, "00000001").contains("spdrman/busfactory"),
        "{text}"
    );
}

#[test]
fn a_row_without_a_repo_renders_blank_not_none_1023() {
    let mut r = open((160, 40));
    show(&mut r, vec![status(2, None)]);
    let text = r.text();
    assert!(text.contains("00000002"), "{text}");
    assert!(!text.contains("None"), "{text}");
}
