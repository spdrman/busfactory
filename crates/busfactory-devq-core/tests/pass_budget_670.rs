use busfactory_devq_core::config::DevqConfig;

#[test]
fn the_pass_budget_defaults_to_two_seconds() {
    assert_eq!(DevqConfig::default().limits.pass_budget_ms, 2_000);
}

#[test]
fn the_pass_budget_can_be_set_but_not_to_zero() {
    let set = DevqConfig::parse("[limits]\npass_budget_ms = 500\n").unwrap();
    assert_eq!(set.limits.pass_budget_ms, 500);
    assert!(DevqConfig::parse("[limits]\npass_budget_ms = 0\n").is_err());
}
