use busfactory_depot_core::config::DepotConfig;

#[test]
fn the_estimate_boarding_keys_have_the_panel_defaults_982() {
    let fleet = DepotConfig::default().fleet;
    assert!(fleet.estimate_boarding);
    assert_eq!(fleet.estimate_overrun_share, 0.2);
    assert_eq!(fleet.estimate_trust_window, 20);
    assert_eq!(fleet.estimate_suspend_hours, 24);
}

#[test]
fn an_estimate_key_out_of_range_is_refused_naming_it_982() {
    for (text, key) in [
        (
            "[fleet]\nestimate_overrun_share = 0.0",
            "fleet.estimate_overrun_share",
        ),
        (
            "[fleet]\nestimate_overrun_share = 1.5",
            "fleet.estimate_overrun_share",
        ),
        (
            "[fleet]\nestimate_trust_window = 4",
            "fleet.estimate_trust_window",
        ),
        (
            "[fleet]\nestimate_suspend_hours = 0",
            "fleet.estimate_suspend_hours",
        ),
    ] {
        let e = DepotConfig::parse(text).unwrap_err();
        assert!(e.message.contains(key), "{text}: {}", e.message);
    }
    DepotConfig::parse("[fleet]\nestimate_boarding = false\nestimate_overrun_share = 0.5").unwrap();
}
