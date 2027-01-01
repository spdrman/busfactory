use busfactory_depot_core::config::DepotConfig;

#[test]
fn the_pin_keys_have_the_defaults_from_the_panel_980() {
    let config = DepotConfig::default();
    let fleet = config.fleet.clone();
    assert!(!fleet.pins);
    assert_eq!(fleet.pin_after_seconds, None);
    assert_eq!(config.pin_after_seconds(), 3600);
    let short = DepotConfig::parse("[limits]\nqueue_timeout_seconds = 1200").unwrap();
    assert_eq!(short.pin_after_seconds(), 600);
    assert_eq!(fleet.pin_stop_margin_seconds, 180);
    assert_eq!(fleet.pin_bus_gone_seconds, 120);
    assert_eq!(fleet.pin_drain_after_seconds, 1800);
    assert_eq!(fleet.pin_move_gain_seconds, 300);
}

#[test]
fn a_pin_age_at_or_above_the_queue_timeout_is_refused_naming_its_key_980() {
    for text in [
        "[limits]\nqueue_timeout_seconds = 3600\n[fleet]\npin_after_seconds = 3600",
        "[fleet]\npin_after_seconds = 20000",
    ] {
        let e = DepotConfig::parse(text).unwrap_err();
        assert!(
            e.message.contains("fleet.pin_after_seconds"),
            "{text}: {}",
            e.message
        );
    }
    DepotConfig::parse("[limits]\nqueue_timeout_seconds = 3600\n[fleet]\npin_after_seconds = 0")
        .unwrap();
}

#[test]
fn a_stop_margin_below_the_report_settle_time_is_refused_naming_its_key_980() {
    let e = DepotConfig::parse(
        "[limits]\nreport_settle_seconds = 300\n[fleet]\npins = true\npin_stop_margin_seconds = 200",
    )
    .unwrap_err();
    assert!(
        e.message.contains("fleet.pin_stop_margin_seconds"),
        "{}",
        e.message
    );
    DepotConfig::parse(
        "[limits]\nreport_settle_seconds = 300\n[fleet]\npins = true\npin_stop_margin_seconds = 300",
    )
    .unwrap();
}

#[test]
fn with_pins_off_a_long_report_settle_time_still_loads_980() {
    DepotConfig::parse("[limits]\nreport_settle_seconds = 300").unwrap();
    DepotConfig::parse(
        "[limits]\nreport_settle_seconds = 300\n[fleet]\npins = false\npin_stop_margin_seconds = 200",
    )
    .unwrap();
}

#[test]
fn the_first_record_keys_are_not_accepted_980() {
    for key in ["pin_starvation_seconds = 3600", "big_share = 0.5"] {
        assert!(
            DepotConfig::parse(&format!("[fleet]\n{key}")).is_err(),
            "{key}"
        );
    }
}
