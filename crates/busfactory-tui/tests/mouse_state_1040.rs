use busfactory_tui::input::MouseState;

#[test]
fn a_session_with_the_mouse_off_never_emits_the_enable_sequence_1040() {
    let mut m = MouseState::new(false, Some("xterm-256color"));
    assert!(!m.enabled());
    assert_eq!(m.sync(false), "");
    assert_eq!(m.sync(true), "");
}

#[test]
fn a_session_with_the_mouse_on_enables_reporting_1040() {
    let mut m = MouseState::new(true, Some("xterm-256color"));
    assert!(m.enabled());
    let on = m.sync(false);
    assert!(on.contains("?1000h") && on.contains("?1006h"), "{on:?}");
    assert!(!on.contains("?1003h"), "{on:?}");
    assert_eq!(m.sync(false), "");
}

#[test]
fn the_toggle_releases_the_mouse_and_takes_it_back_1040() {
    let mut m = MouseState::new(true, Some("xterm-256color"));
    m.sync(true);
    m.toggle();
    assert!(!m.enabled());
    let off = m.sync(true);
    assert!(
        off.contains("?1000l") && off.contains("?1003l") && off.contains("?1006l"),
        "{off:?}"
    );
    assert_eq!(m.sync(true), "");
    m.toggle();
    assert!(m.enabled());
    let on = m.sync(true);
    assert!(on.contains("?1000h") && on.contains("?1003h"), "{on:?}");
}

#[test]
fn the_toggle_can_turn_a_session_started_with_no_mouse_on_1040() {
    let mut m = MouseState::new(false, Some("xterm-256color"));
    m.toggle();
    assert!(m.enabled());
    assert!(m.sync(false).contains("?1000h"));
}

#[test]
fn a_terminal_without_mouse_reporting_stays_off_whatever_the_toggle_says_1040() {
    let mut m = MouseState::new(true, Some("dumb"));
    assert!(!m.enabled());
    m.toggle();
    assert!(!m.enabled());
    assert_eq!(m.sync(true), "");
}
