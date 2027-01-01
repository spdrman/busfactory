use busfactory_depot_core::config::DepotConfig;

#[test]
fn the_cache_table_sets_the_affinity_wait_and_it_defaults_to_two_minutes_697() {
    let set = DepotConfig::parse("[cache]\naffinity_wait_seconds = 30\n").unwrap();
    assert_eq!(
        serde_json::to_value(&set).unwrap()["cache"]["affinity_wait_seconds"],
        30
    );
    assert_eq!(
        serde_json::to_value(DepotConfig::default()).unwrap()["cache"]["affinity_wait_seconds"],
        120
    );
}

#[test]
fn an_unknown_key_in_the_cache_table_is_refused_697() {
    assert!(DepotConfig::parse("[cache]\nnonsense = 1\n").is_err());
}

#[test]
fn the_budget_defaults_to_seven_idle_days_and_a_byte_cap_per_bus_697() {
    let value = serde_json::to_value(DepotConfig::default()).unwrap();
    assert_eq!(value["cache"]["idle_days"], 7);
    assert!(value["cache"]["max_bytes_per_bus"].is_string());
    let set =
        DepotConfig::parse("[cache]\nidle_days = 2\nmax_bytes_per_bus = \"10GiB\"\n").unwrap();
    assert_eq!(serde_json::to_value(&set).unwrap()["cache"]["idle_days"], 2);
    assert!(DepotConfig::parse("[cache]\nmax_bytes_per_bus = \"lots\"\n").is_err());
}

#[test]
fn a_cap_on_keys_per_principal_is_off_by_default_and_can_be_set_945() {
    let value = serde_json::to_value(DepotConfig::default()).unwrap();
    assert_eq!(value["cache"]["max_keys_per_principal"], 0);
    let set = DepotConfig::parse("[cache]\nmax_keys_per_principal = 25\n").unwrap();
    assert_eq!(
        serde_json::to_value(&set).unwrap()["cache"]["max_keys_per_principal"],
        25
    );
}

#[test]
fn the_forge_poller_is_off_unless_configured_and_reads_a_token_file_697() {
    let off = serde_json::to_value(DepotConfig::default()).unwrap();
    assert!(off["cache"]["forge"].is_null());
    let on = DepotConfig::parse(
        "[cache.forge]\napi_url = \"https://api.github.com\"\ntoken_file = \"/etc/depot/forge.token\"\n",
    )
    .unwrap();
    let value = serde_json::to_value(&on).unwrap();
    assert_eq!(value["cache"]["forge"]["interval_seconds"], 120);
    assert_eq!(
        value["cache"]["forge"]["token_file"],
        "/etc/depot/forge.token"
    );
    assert!(DepotConfig::parse("[cache.forge]\napi_url = \"https://api.github.com\"\n").is_err());
}
