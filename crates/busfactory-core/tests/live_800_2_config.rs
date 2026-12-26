use busfactory_core::config::{load, Config, Limits};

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

#[test]
fn issue_800_a_project_cannot_change_how_much_is_looked_through_for_the_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (user, project) = (
        dir.path().join("config.toml"),
        dir.path().join("settings.toml"),
    );
    for theirs in [1, 900_000] {
        let text = format!("[limits]\nmax_live_journeys = 2\nmax_project_entries = {theirs}\n");
        std::fs::write(&project, text).unwrap();
        for (mine, holds) in [("", 500_000), ("[limits]\nmax_project_entries = 7\n", 7)] {
            std::fs::write(&user, mine).unwrap();
            let loaded = load(&user, Some(&project)).unwrap();
            assert_eq!(loaded.config.limits.max_project_entries, holds);
            assert_eq!(
                loaded.config.limits.max_live_journeys, 2,
                "the rest still counts"
            );
            let says = "settings.toml:3: limits.max_project_entries is user-only, ignored here";
            assert!(
                loaded.warnings.iter().any(|w| w.ends_with(says)),
                "{:?}",
                loaded.warnings
            );
        }
    }
}
