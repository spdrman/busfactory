use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::estimates::Estimate;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_tui::depot_detail::estimate_lines;

const GIB: u64 = 1 << 30;

fn finished(over_asked: bool) -> busfactory_depot_core::PassengerStatus {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = FakeClient::default();
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), "test".into()],
            profile: Some("unit-test".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let id = rt.block_on(client.submit(&request)).unwrap().ticket_id;
    let mut status = rt.block_on(client.status(id)).unwrap();
    status.estimate = Some(Estimate {
        asked_memory_bytes: 10 * GIB,
        asked_cpu_millicores: 4000,
        peak_anon_bytes: Some(2 * GIB),
        peak_memory_bytes: Some(9 * GIB),
        used_cpu_millicores: Some(900),
        suggested_memory_bytes: Some(3 * GIB),
        samples: 10,
        over_asked,
    });
    status
}

#[test]
fn the_passenger_view_shows_the_suggestion_and_the_over_ask_flag_1027() {
    let lines = estimate_lines(&finished(true)).join("\n");
    assert!(lines.contains("suggest 3GiB"), "{lines}");
    assert!(
        lines.contains("peak_memory 9GiB (includes cache)"),
        "{lines}"
    );
    assert!(lines.contains("asked over 2x"), "{lines}");
}

#[test]
fn a_fair_ask_shows_no_flag_and_no_estimate_shows_nothing_1027() {
    let lines = estimate_lines(&finished(false)).join("\n");
    assert!(lines.contains("suggest 3GiB"), "{lines}");
    assert!(!lines.contains("asked over 2x"), "{lines}");
    let mut none = finished(false);
    none.estimate = None;
    assert!(estimate_lines(&none).is_empty());
}
