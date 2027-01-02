mod common;

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_tui::depot::{DepotView, Effect, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;

fn open(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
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
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    })));
    r.settle();
    r
}

fn press_m(r: &mut Rig) -> Option<Effect> {
    let effect = r.ui.depot.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('m'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    r.settle();
    effect
}

#[test]
fn the_footer_names_the_mouse_key_at_120_columns_1040() {
    let r = open((120, 40));
    assert!(r.text().contains("m select text"), "{}", r.text());
}

#[test]
fn the_footer_names_the_mouse_key_at_80_columns_1040() {
    let r = open((80, 24));
    assert!(r.text().contains("m select"), "{}", r.text());
}

#[test]
fn the_m_key_asks_the_loop_to_flip_mouse_capture_1040() {
    let mut r = open((120, 40));
    let effect = press_m(&mut r);
    assert_eq!(format!("{effect:?}"), "Some(ToggleMouse)");
}

#[test]
fn the_footer_follows_the_toggle_and_back_1040() {
    let mut r = open((120, 40));
    press_m(&mut r);
    assert!(r.text().contains("m mouse on"), "{}", r.text());
    assert!(!r.text().contains("m select text"), "{}", r.text());
    press_m(&mut r);
    assert!(r.text().contains("m select text"), "{}", r.text());
}

#[test]
fn the_narrow_footer_follows_the_toggle_1040() {
    let mut r = open((80, 24));
    press_m(&mut r);
    assert!(r.text().contains("m mouse"), "{}", r.text());
    assert!(!r.text().contains("m select"), "{}", r.text());
}

#[test]
fn the_help_names_the_toggle_and_the_terminals_own_override_1040() {
    let mut r = open((120, 40));
    r.ui.depot.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('?'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    r.settle();
    let text = r.text();
    assert!(text.contains("Shift+drag"), "{text}");
    assert!(text.contains("Option+drag"), "{text}");
    assert!(text.contains("mouse capture"), "{text}");
}
