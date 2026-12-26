use busfactory_core::config::{Config, Limits};

#[test]
fn the_two_live_limits_default_to_four_and_can_be_set() {
    let l = Limits::default();
    assert_eq!((l.max_live_journeys, l.max_clis_per_account), (4, 4));
    assert_eq!(l.max_concurrent_shifts, 8);
    let cfg: Config =
        toml::from_str("[limits]\nmax_live_journeys = 2\nmax_clis_per_account = 3\n").unwrap();
    assert_eq!(
        (
            cfg.limits.max_live_journeys,
            cfg.limits.max_clis_per_account
        ),
        (2, 3)
    );
    assert_eq!(cfg.limits.max_concurrent_shifts, 8);
    assert_eq!(cfg.limits.max_project_entries, 500_000);
}
