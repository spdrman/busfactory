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

#[test]
fn the_budget_defaults_to_seven_idle_days_and_a_byte_cap_per_node_697() {
    let value = serde_json::to_value(DevqConfig::default()).unwrap();
    assert_eq!(value["cache"]["idle_days"], 7);
    assert!(value["cache"]["max_bytes_per_node"].is_string());
    let set =
        DevqConfig::parse("[cache]\nidle_days = 2\nmax_bytes_per_node = \"10GiB\"\n").unwrap();
    assert_eq!(serde_json::to_value(&set).unwrap()["cache"]["idle_days"], 2);
    assert!(DevqConfig::parse("[cache]\nmax_bytes_per_node = \"lots\"\n").is_err());
}

#[test]
fn the_forge_poller_is_off_unless_configured_and_reads_a_token_file_697() {
    let off = serde_json::to_value(DevqConfig::default()).unwrap();
    assert!(off["cache"]["forge"].is_null());
    let on = DevqConfig::parse(
        "[cache.forge]\napi_url = \"https://api.github.com\"\ntoken_file = \"/etc/devq/forge.token\"\n",
    )
    .unwrap();
    let value = serde_json::to_value(&on).unwrap();
    assert_eq!(value["cache"]["forge"]["interval_seconds"], 120);
    assert_eq!(
        value["cache"]["forge"]["token_file"],
        "/etc/devq/forge.token"
    );
    assert!(DevqConfig::parse("[cache.forge]\napi_url = \"https://api.github.com\"\n").is_err());
}
