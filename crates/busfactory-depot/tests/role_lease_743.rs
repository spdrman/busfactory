use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::role_lease::RoleLeaseChange;
use busfactory_depot::roster::RoleChange;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::fake::FakeBackend;

const START_MS: u64 = 1_000_000;
const FORTY_FIVE_MIN_MS: u64 = 45 * 60 * 1000;

fn operator() -> Principal {
    Principal {
        name: "rom".into(),
        operator: true,
    }
}

fn lease(role: Role, for_seconds: u64) -> RoleLeaseChange {
    RoleLeaseChange {
        role,
        why: "benchmark turn".into(),
        for_seconds,
    }
}

fn open(state: &std::path::Path, clock: &Arc<FakeClock>) -> Arc<Coordinator> {
    let mut config = DepotConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.pool.expected_workers = vec!["MARS".into()];
    Coordinator::open(
        config,
        None,
        Arc::new(FakeBackend::new(clock.clone())),
        clock.clone(),
    )
    .unwrap()
}

struct Rig {
    _dir: tempfile::TempDir,
    state: std::path::PathBuf,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let clock = Arc::new(FakeClock::at(START_MS));
    let coordinator = open(&state, &clock);
    Rig {
        _dir: dir,
        state,
        clock,
        coordinator,
    }
}

fn role_in_config(c: &Coordinator, host: &str) -> Option<Role> {
    c.config()
        .node_roles()
        .find(|(name, _)| name.eq_ignore_ascii_case(host))
        .map(|(_, role)| role)
}

fn role_in_roster(c: &Coordinator, host: &str) -> Option<Role> {
    c.roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(host))
        .and_then(|m| m.role)
}

async fn set(c: &Coordinator, host: &str, role: Role) {
    c.set_role(
        &operator(),
        host,
        &RoleChange {
            role,
            why: "by hand".into(),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_leased_role_applies_at_once_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 45 * 60))
        .await
        .unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Worker)
    );
    assert_eq!(
        role_in_roster(&rig.coordinator, "colima"),
        Some(Role::Worker)
    );
}

#[tokio::test]
async fn the_role_goes_back_to_what_it_was_when_the_lease_ends_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 45 * 60))
        .await
        .unwrap();
    rig.clock.advance(FORTY_FIVE_MIN_MS - 1);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Worker)
    );
    rig.clock.advance(1);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Control)
    );
    assert_eq!(
        role_in_roster(&rig.coordinator, "colima"),
        Some(Role::Control)
    );
}

#[tokio::test]
async fn a_node_that_had_no_role_has_none_again_after_the_lease_743() {
    let rig = rig();
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 60))
        .await
        .unwrap();
    rig.clock.advance(60_000);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(role_in_config(&rig.coordinator, "colima"), None);
    assert_eq!(role_in_roster(&rig.coordinator, "colima"), None);
}

#[tokio::test]
async fn a_lease_outlives_a_coordinator_restart_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 45 * 60))
        .await
        .unwrap();
    drop(rig.coordinator);
    rig.clock.advance(10 * 60 * 1000);
    let second = open(&rig.state, &rig.clock);
    assert_eq!(role_in_config(&second, "colima"), Some(Role::Worker));
    rig.clock.advance(35 * 60 * 1000);
    second.reconcile().await.unwrap();
    assert_eq!(role_in_config(&second, "colima"), Some(Role::Control));
}

#[tokio::test]
async fn a_lease_that_ran_out_while_the_coordinator_was_down_is_reverted_at_the_start_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 45 * 60))
        .await
        .unwrap();
    drop(rig.coordinator);
    rig.clock.advance(FORTY_FIVE_MIN_MS + 1);
    let second = open(&rig.state, &rig.clock);
    assert_eq!(role_in_config(&second, "colima"), Some(Role::Control));
    assert_eq!(role_in_roster(&second, "colima"), Some(Role::Control));
}

#[tokio::test]
async fn asking_again_before_the_end_pushes_the_end_out_and_keeps_the_first_role_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 600))
        .await
        .unwrap();
    rig.clock.advance(500_000);
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 600))
        .await
        .unwrap();
    rig.clock.advance(500_000);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Worker)
    );
    rig.clock.advance(100_000);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Control)
    );
}

#[tokio::test]
async fn a_client_that_dies_and_stops_asking_leaves_the_node_as_it_was_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    for _ in 0..3 {
        rig.coordinator
            .lease_role(&operator(), "colima", &lease(Role::Worker, 120))
            .await
            .unwrap();
        rig.clock.advance(100_000);
        rig.coordinator.reconcile().await.unwrap();
        assert_eq!(
            role_in_config(&rig.coordinator, "colima"),
            Some(Role::Worker)
        );
    }
    rig.clock.advance(21_000);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Control)
    );
}

#[tokio::test]
async fn a_role_set_by_hand_during_a_lease_ends_it_and_stays_743() {
    let rig = rig();
    set(&rig.coordinator, "colima", Role::Control).await;
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 600))
        .await
        .unwrap();
    set(&rig.coordinator, "colima", Role::Worker).await;
    set(&rig.coordinator, "colima", Role::Control).await;
    set(&rig.coordinator, "colima", Role::Worker).await;
    rig.clock.advance(600_000);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        role_in_config(&rig.coordinator, "colima"),
        Some(Role::Worker)
    );
}

#[tokio::test]
async fn only_an_operator_leases_and_the_time_is_bounded_743() {
    let rig = rig();
    let guest = Principal {
        name: "alice".into(),
        operator: false,
    };
    assert!(rig
        .coordinator
        .lease_role(&guest, "colima", &lease(Role::Worker, 60))
        .await
        .is_err());
    assert!(rig
        .coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 0))
        .await
        .is_err());
    assert!(rig
        .coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 24 * 3600 + 1))
        .await
        .is_err());
    assert!(rig
        .coordinator
        .lease_role(&operator(), "colima; rm", &lease(Role::Worker, 60))
        .await
        .is_err());
    assert_eq!(role_in_roster(&rig.coordinator, "colima"), None);
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 24 * 3600))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_audit_names_the_start_and_the_end_of_a_lease_743() {
    let rig = rig();
    rig.coordinator
        .lease_role(&operator(), "colima", &lease(Role::Worker, 60))
        .await
        .unwrap();
    rig.clock.advance(60_000);
    rig.coordinator.reconcile().await.unwrap();
    let kinds: Vec<(String, String)> = rig
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind.starts_with("role_lease"))
        .map(|e| (e.kind, e.actor))
        .collect();
    assert_eq!(
        kinds,
        [
            ("role_lease".to_owned(), "rom".to_owned()),
            ("role_lease_end".to_owned(), "role-lease".to_owned())
        ]
    );
}
