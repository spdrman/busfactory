#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;

use busfactory_depot::auth::Principal;
use busfactory_depot::client::HttpClient;
use busfactory_depot::role_lease::RoleLeaseChange;
use busfactory_depot::roster::{BusChange, RoleChange, Standing};
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::{DepotError, ErrorCode};
use fleet_rig::{fleet, size, token, Fleet};

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn two_buses() -> Fleet {
    fleet(&[("MARS", size(4, 8)), ("HIGARA", size(4, 8))])
}

fn change(standing: &str, why: &str) -> BusChange {
    serde_json::from_value(serde_json::json!({ "standing": standing, "why": why })).unwrap()
}

fn maintain() -> BusChange {
    change("maintenance", "disk swap")
}

fn role() -> RoleChange {
    RoleChange {
        role: Role::Bus,
        why: "back".into(),
    }
}

fn lease() -> RoleLeaseChange {
    RoleLeaseChange {
        role: Role::Bus,
        why: "for an hour".into(),
        for_seconds: 3600,
    }
}

fn spellings(fleet: &Fleet) -> Vec<String> {
    fleet
        .coordinator
        .roster()
        .unwrap()
        .into_iter()
        .map(|m| m.hostname)
        .collect()
}

fn names_the_buses_that_exist(e: &DepotError, asked: &str) {
    assert_eq!(e.code, ErrorCode::NotFound, "{e:?}");
    assert!(e.message.contains(asked), "{}", e.message);
    assert!(e.message.contains("MARS"), "{}", e.message);
    assert!(e.message.contains("HIGARA"), "{}", e.message);
    assert!(!e.retryable, "{e:?}");
}

#[tokio::test]
async fn a_bus_change_finds_the_bus_in_any_letter_case_768() {
    let fleet = two_buses();
    for asked in ["mars", "Mars", "MARS"] {
        fleet
            .coordinator
            .set_bus(&operator(), asked, &maintain())
            .await
            .unwrap();
    }
    assert_eq!(spellings(&fleet), ["MARS"]);
}

#[tokio::test]
async fn a_role_change_finds_the_bus_in_any_letter_case_768() {
    let fleet = two_buses();
    fleet
        .coordinator
        .set_role(&operator(), "higara", &role())
        .await
        .unwrap();
    assert_eq!(spellings(&fleet), ["HIGARA"]);
}

#[tokio::test]
async fn a_role_lease_finds_the_bus_in_any_letter_case_768() {
    let fleet = two_buses();
    fleet
        .coordinator
        .lease_role(&operator(), "higara", &lease())
        .await
        .unwrap();
    assert_eq!(spellings(&fleet), ["HIGARA"]);
}

#[tokio::test]
async fn an_unknown_bus_is_answered_with_the_names_that_exist_768() {
    let fleet = two_buses();
    let e = fleet
        .coordinator
        .set_bus(&operator(), "venus", &maintain())
        .await
        .unwrap_err();
    names_the_buses_that_exist(&e, "venus");
    assert!(spellings(&fleet).is_empty(), "{:?}", spellings(&fleet));
}

#[tokio::test]
async fn a_bus_that_is_only_declared_in_the_config_is_found_in_any_case_768() {
    let dir = tempfile::tempdir().unwrap();
    let clock = std::sync::Arc::new(busfactory_depot_core::clock::FakeClock::at(1_000_000));
    let backend = std::sync::Arc::new(busfactory_depot_core::fake::FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.expected_buses = vec!["Colima".into()];
    let coordinator =
        busfactory_depot::coordinator::Coordinator::open(config, None, backend, clock).unwrap();
    coordinator
        .set_bus(&operator(), "colima", &change("in", "joined"))
        .await
        .unwrap();
    let members = coordinator.roster().unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].hostname, "Colima");
}

#[tokio::test]
async fn a_bus_the_roster_knows_but_the_swarm_lost_is_still_found_in_any_case_768() {
    let fleet = two_buses();
    fleet
        .coordinator
        .set_bus(&operator(), "HIGARA", &maintain())
        .await
        .unwrap();
    fleet.backend.remove_bus("HIGARA");
    fleet
        .coordinator
        .set_bus(&operator(), "higara", &change("out", "retired"))
        .await
        .unwrap();
    let members = fleet.coordinator.roster().unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].hostname, "HIGARA");
    assert_eq!(members[0].standing, Standing::Out);
}

#[tokio::test]
async fn forgetting_the_cache_copies_of_a_bus_matches_the_name_in_any_case_768() {
    let fleet = two_buses();
    let drop = busfactory_depot_core::api::CacheDrop {
        forget_bus: Some("mars".into()),
        ..Default::default()
    };
    fleet
        .coordinator
        .cache_drop(&operator(), &drop)
        .await
        .unwrap();
}

async fn http(fleet: &Fleet, address: SocketAddr) -> HttpClient {
    let file = fleet.dir.path().join("op.token");
    std::fs::write(&file, token("op")).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    HttpClient::connect(&config).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_gets_not_found_with_the_names_not_manager_unavailable_768() {
    let fleet = two_buses();
    let address = fleet.serve().await;
    let op = http(&fleet, address).await;
    let e = op.set_bus("venus", &maintain()).await.unwrap_err();
    names_the_buses_that_exist(&e, "venus");
    op.set_bus("mars", &maintain()).await.unwrap();
    let members = op.roster().await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].hostname, "MARS");
}
