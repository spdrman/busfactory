use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::resources::ResourceRequest;
use busfactory_depot_core::worker::{Availability, Platform, WorkerInfo};

const RESERVE: &str = "[server]\nreserve = { cpu = \"2\", memory = \"8GiB\" }\n";

fn coordinator_node(eligible: bool) -> WorkerInfo {
    WorkerInfo {
        id: "n".into(),
        hostname: "HIGARA".into(),
        platform: Platform::default(),
        eligible,
        availability: Availability::Ready,
        total: ResourceRequest { nano_cpus: 5_000_000_000, memory_bytes: 27 << 30 },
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
        host: None,
        availability_reason: None,
        disk: None,
        ineligible_reasons: Vec::new(),
    }
}

#[test]
fn the_coordinators_node_does_not_take_jobs_by_default() {
    assert!(!DepotConfig::default().pool.manager_takes_jobs);
    assert!(!DepotConfig::parse("").unwrap().pool.manager_takes_jobs);
}

#[test]
fn taking_jobs_on_the_manager_without_a_reserve_is_refused_naming_both_settings() {
    let e = DepotConfig::parse("[pool]\nmanager_takes_jobs = true\n").unwrap_err();
    assert!(e.message.contains("pool.manager_takes_jobs"), "{}", e.message);
    assert!(e.message.contains("server.reserve"), "{}", e.message);
}

#[test]
fn taking_jobs_on_the_manager_with_a_reserve_is_accepted() {
    let config = DepotConfig::parse(&format!("[pool]\nmanager_takes_jobs = true\n{RESERVE}")).unwrap();
    assert!(config.pool.manager_takes_jobs);
}

#[test]
fn a_node_has_a_role() {
    let config = DepotConfig::parse("[nodes.HIGARA]\nrole = \"control\"\n[nodes.MARS]\nrole = \"worker\"\n").unwrap();
    assert_eq!(config.nodes["HIGARA"].role, Some(Role::Control));
    assert_eq!(config.nodes["MARS"].role, Some(Role::Worker));
    assert!(DepotConfig::parse("[nodes.MARS]\nrole = \"boss\"\n").is_err());
}

#[test]
fn expecting_a_control_node_as_a_worker_is_a_config_error() {
    let e = DepotConfig::parse("[pool]\nexpected_workers = [\"higara\", \"MARS\"]\n[nodes.HIGARA]\nrole = \"control\"\n").unwrap_err();
    assert!(e.message.contains("expected_workers"), "{}", e.message);
    assert!(e.message.contains("HIGARA") || e.message.contains("higara"), "{}", e.message);
}

#[test]
fn doctor_fails_when_the_coordinators_node_is_eligible() {
    let config = DepotConfig::default();
    let failure = config.coordinator_eligible_failure(&[coordinator_node(true)]).unwrap();
    assert!(failure.contains("HIGARA") && failure.contains("manager_takes_jobs"), "{failure}");
    assert_eq!(config.coordinator_eligible_failure(&[coordinator_node(false)]), None);
}

#[test]
fn a_coordinator_node_that_was_made_a_worker_on_purpose_is_not_a_failure() {
    let config = DepotConfig::parse(&format!("[nodes.HIGARA]\nrole = \"worker\"\n{RESERVE}")).unwrap();
    assert_eq!(config.coordinator_eligible_failure(&[coordinator_node(true)]), None);
}
