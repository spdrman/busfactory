use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::resources::ResourceRequest;

fn parse(extra: &str) -> Result<DepotConfig, busfactory_depot_core::DepotError> {
    DepotConfig::parse(&format!("[server]\n{extra}"))
}

#[test]
fn a_server_reserve_is_read_as_cpu_and_memory() {
    let config = parse("reserve = { cpu = \"2\", memory = \"8GiB\" }").unwrap();
    assert_eq!(
        config.server_reserve().unwrap(),
        Some(ResourceRequest {
            nano_cpus: 2_000_000_000,
            memory_bytes: 8 << 30,
        })
    );
}

#[test]
fn no_reserve_means_nothing_is_held_back() {
    let config = parse("").unwrap();
    assert_eq!(config.server_reserve().unwrap(), None);
}

#[test]
fn a_reserve_that_is_not_a_size_is_refused() {
    let error = parse("reserve = { cpu = \"2\", memory = \"lots\" }").unwrap_err();
    assert!(
        error.message.contains("server.reserve"),
        "{}",
        error.message
    );
}

#[test]
fn a_reserve_with_a_typo_is_refused() {
    assert!(parse("reserve = { cpu = \"2\", memory = \"8GiB\", disk = \"1\" }").is_err());
}
