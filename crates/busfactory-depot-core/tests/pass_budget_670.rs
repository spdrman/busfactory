use busfactory_depot_core::config::DepotConfig;

#[test]
fn the_pass_budget_defaults_to_two_seconds() {
    assert_eq!(DepotConfig::default().limits.pass_budget_ms, 2_000);
}

#[test]
fn the_pass_budget_can_be_set_but_not_to_zero() {
    let set = DepotConfig::parse("[limits]\npass_budget_ms = 500\n").unwrap();
    assert_eq!(set.limits.pass_budget_ms, 500);
    assert!(DepotConfig::parse("[limits]\npass_budget_ms = 0\n").is_err());
}
