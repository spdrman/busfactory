use busfactory_depot_core::bus::{Availability, BusInfo, Platform};
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::resources::ResourceRequest;

const RESERVE: &str = "[server]\nreserve = { cpu = \"2\", memory = \"8GiB\" }\n";

fn coordinator_bus(eligible: bool) -> BusInfo {
    BusInfo {
        id: "n".into(),
        hostname: "HIGARA".into(),
        platform: Platform::default(),
        eligible,
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: 5_000_000_000,
            memory_bytes: 27 << 30,
        },
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: true,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
        ineligible_reasons: Vec::new(),
    }
}

#[test]
fn the_coordinators_bus_does_not_take_passengers_by_default() {
    assert!(!DepotConfig::default().fleet.manager_takes_passengers);
    assert!(
        !DepotConfig::parse("")
            .unwrap()
            .fleet
            .manager_takes_passengers
    );
}

#[test]
fn taking_passengers_on_the_manager_without_a_reserve_is_refused_naming_both_settings() {
    let e = DepotConfig::parse("[fleet]\nmanager_takes_passengers = true\n").unwrap_err();
    assert!(
        e.message.contains("fleet.manager_takes_passengers"),
        "{}",
        e.message
    );
    assert!(e.message.contains("server.reserve"), "{}", e.message);
}

#[test]
fn taking_passengers_on_the_manager_with_a_reserve_is_accepted() {
    let config = DepotConfig::parse(&format!(
        "[fleet]\nmanager_takes_passengers = true\n{RESERVE}"
    ))
    .unwrap();
    assert!(config.fleet.manager_takes_passengers);
}

#[test]
fn a_bus_has_a_role() {
    let config =
        DepotConfig::parse("[buses.HIGARA]\nrole = \"control\"\n[buses.MARS]\nrole = \"bus\"\n")
            .unwrap();
    assert_eq!(config.buses["HIGARA"].role, Some(Role::Control));
    assert_eq!(config.buses["MARS"].role, Some(Role::Bus));
    assert!(DepotConfig::parse("[buses.MARS]\nrole = \"boss\"\n").is_err());
}

#[test]
fn expecting_a_control_bus_as_a_bus_is_a_config_error() {
    let e = DepotConfig::parse(
        "[fleet]\nexpected_buses = [\"higara\", \"MARS\"]\n[buses.HIGARA]\nrole = \"control\"\n",
    )
    .unwrap_err();
    assert!(e.message.contains("expected_buses"), "{}", e.message);
    assert!(
        e.message.contains("HIGARA") || e.message.contains("higara"),
        "{}",
        e.message
    );
}

#[test]
fn doctor_fails_when_the_coordinators_bus_is_eligible() {
    let config = DepotConfig::default();
    let failure = config
        .coordinator_eligible_failure(&[coordinator_bus(true)])
        .unwrap();
    assert!(
        failure.contains("HIGARA") && failure.contains("manager_takes_passengers"),
        "{failure}"
    );
    assert_eq!(
        config.coordinator_eligible_failure(&[coordinator_bus(false)]),
        None
    );
}

#[test]
fn a_coordinator_bus_that_was_made_a_bus_on_purpose_is_not_a_failure() {
    let config = DepotConfig::parse(&format!("[buses.HIGARA]\nrole = \"bus\"\n{RESERVE}")).unwrap();
    assert_eq!(
        config.coordinator_eligible_failure(&[coordinator_bus(true)]),
        None
    );
}
