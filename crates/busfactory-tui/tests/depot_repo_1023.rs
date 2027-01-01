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

fn open() -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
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

#[test]
fn each_row_of_the_depot_table_names_the_repo_of_its_job_1023() {
    let mut r = open();
    show(&mut r, vec![status(1, Some("spdrman/busfactory"))]);
    let text = r.text();
    assert!(text.contains("repo"), "{text}");
    assert!(text.contains("spdrman/busfactory"), "{text}");
}

#[test]
fn a_row_without_a_repo_renders_blank_not_none_1023() {
    let mut r = open();
    show(&mut r, vec![status(2, None)]);
    let text = r.text();
    assert!(text.contains("00000002"), "{text}");
    assert!(!text.contains("None"), "{text}");
}
