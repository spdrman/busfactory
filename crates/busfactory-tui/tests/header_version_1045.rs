mod common;

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;
const LABEL: &str = "0.4.4-rc3";
const UNTAGGED: &str = "0.4.4-rc3 6ce6d36b";

fn dashboard(size: (u16, u16), label: &str) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.ui.version = label.to_owned();
    r.settle();
    r
}

fn with_depot(size: (u16, u16), label: &str, coordinator: Option<&str>) -> Rig {
    let mut r = dashboard(size, label);
    r.type_text("/depot");
    r.key(K::Enter);
    assert_eq!(modal(&r).as_deref(), Some("depot"));
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(DepotView {
        passengers: Vec::new(),
        more: false,
        buses: BusesResponse {
            observed_at_ms: T0,
            backend_healthy: true,
            coordinator_version: coordinator.map(str::to_owned),
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    })));
    r.settle();
    r
}

fn header_line(r: &Rig) -> String {
    r.text()
        .lines()
        .find(|l| l.contains("BUSFACTORY"))
        .unwrap_or_else(|| panic!("no header:\n{}", r.text()))
        .to_owned()
}

#[test]
fn the_dashboard_header_shows_the_client_version_in_brackets_1045() {
    for size in [(80, 24), (120, 40)] {
        let r = dashboard(size, LABEL);
        let line = header_line(&r);
        assert!(line.contains("[0.4.4-rc3]"), "{size:?}: {line}");
    }
}

#[test]
fn an_untagged_build_shows_the_version_and_the_short_commit_1045() {
    for size in [(80, 24), (120, 40)] {
        let r = dashboard(size, UNTAGGED);
        let line = header_line(&r);
        assert!(line.contains("[0.4.4-rc3 6ce6d36b]"), "{size:?}: {line}");
    }
}

#[test]
fn the_depot_screen_keeps_the_version_on_top_1045() {
    for size in [(80, 24), (120, 40)] {
        let r = with_depot(size, LABEL, None);
        let line = header_line(&r);
        assert!(line.contains("[0.4.4-rc3]"), "{size:?}: {line}");
        assert!(!line.contains("coordinator"), "{size:?}: {line}");
    }
}

#[test]
fn a_matching_coordinator_adds_nothing_1045() {
    for size in [(80, 24), (120, 40)] {
        let r = with_depot(size, LABEL, Some(env!("CARGO_PKG_VERSION")));
        let line = header_line(&r);
        assert!(line.contains("[0.4.4-rc3]"), "{size:?}: {line}");
        assert!(!line.contains("coordinator"), "{size:?}: {line}");
    }
}

#[test]
fn a_different_coordinator_is_named_in_the_warning_colour_1045() {
    for size in [(80, 24), (120, 40)] {
        let r = with_depot(size, UNTAGGED, Some("0.4.4-rc2"));
        let line = header_line(&r);
        let want = "[0.4.4-rc3 6ce6d36b | coordinator 0.4.4-rc2]";
        assert!(line.contains(want), "{size:?}: {line}");
        let cell = r.cell_of("coordinator");
        assert_eq!(cell.fg, Theme::recording().warn, "{size:?}");
    }
}

#[test]
fn the_version_is_never_the_part_that_gets_cut_1045() {
    let r = with_depot((80, 24), UNTAGGED, Some("0.4.4-rc2"));
    let line = header_line(&r);
    assert!(line.contains("rc2]"), "{line}");
    assert!(line.contains("BUSFACTORY"), "{line}");
}
