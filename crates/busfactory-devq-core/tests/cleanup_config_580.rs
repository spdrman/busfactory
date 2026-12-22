use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::resources::parse_bytes;

#[test]
fn the_defaults_are_our_rule_20_percent_free_and_a_few_images_kept() {
    let c = DevqConfig::default().cleanup;
    assert_eq!(c.free_floor_percent, 20);
    assert_eq!(c.keep_last_images, 3);
    assert_eq!(c.build_cache_max_age_hours, 72);
    assert!(parse_bytes(&c.state_dir_ceiling).unwrap() >= 1 << 30);
}

#[test]
fn a_cleanup_section_overrides_them() {
    let c = DevqConfig::parse("[cleanup]\nfree_floor_percent = 30\nkeep_last_images = 1\nstate_dir_ceiling = \"10GiB\"\n").unwrap().cleanup;
    assert_eq!((c.free_floor_percent, c.keep_last_images), (30, 1));
    assert_eq!(parse_bytes(&c.state_dir_ceiling).unwrap(), 10 << 30);
}

#[test]
fn a_floor_that_is_zero_or_above_90_is_refused() {
    for bad in ["0", "91", "100"] {
        let e = DevqConfig::parse(&format!("[cleanup]\nfree_floor_percent = {bad}\n")).unwrap_err();
        assert!(e.message.contains("free_floor_percent"), "{bad}: {}", e.message);
    }
}

#[test]
fn a_ceiling_that_is_not_a_size_is_refused() {
    let e = DevqConfig::parse("[cleanup]\nstate_dir_ceiling = \"lots\"\n").unwrap_err();
    assert!(e.message.contains("state_dir_ceiling"), "{}", e.message);
}

#[test]
fn an_unknown_key_is_still_an_error() {
    assert!(DevqConfig::parse("[cleanup]\nfree_flor_percent = 20\n").is_err());
}
