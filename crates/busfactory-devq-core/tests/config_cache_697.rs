use busfactory_devq_core::config::DevqConfig;

#[test]
fn the_cache_table_sets_the_affinity_wait_and_it_defaults_to_two_minutes_697() {
    let set = DevqConfig::parse("[cache]\naffinity_wait_seconds = 30\n").unwrap();
    assert_eq!(
        serde_json::to_value(&set).unwrap()["cache"]["affinity_wait_seconds"],
        30
    );
    assert_eq!(
        serde_json::to_value(DevqConfig::default()).unwrap()["cache"]["affinity_wait_seconds"],
        120
    );
}

#[test]
fn an_unknown_key_in_the_cache_table_is_refused_697() {
    assert!(DevqConfig::parse("[cache]\nnonsense = 1\n").is_err());
}
