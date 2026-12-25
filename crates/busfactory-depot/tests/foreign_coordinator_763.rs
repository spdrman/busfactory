#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use fleet_rig::fleet;

#[tokio::test]
async fn a_service_with_another_managed_label_and_a_token_secret_stops_the_start_763() {
    let fleet = fleet(&[]);
    fleet.backend.add_foreign_service(
        "other-run-1",
        &["other.managed", "other.fleet"],
        &["other-token"],
    );
    fleet
        .backend
        .add_foreign_service("other-run-2", &["x.managed"], &["a-token", "ca"]);
    let refused = fleet
        .coordinator
        .refuse_another_coordinator()
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("other-run-1"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("other-run-2"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("drained first"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn only_the_services_with_both_signs_are_named_763() {
    let fleet = fleet(&[]);
    fleet
        .backend
        .add_foreign_service("bad", &["other.managed"], &["other-token"]);
    fleet
        .backend
        .add_foreign_service("labels-only", &["other.managed"], &["ca"]);
    let refused = fleet
        .coordinator
        .refuse_another_coordinator()
        .await
        .unwrap_err();
    assert!(refused.message.contains("bad"));
    assert!(!refused.message.contains("labels-only"));
}

#[tokio::test]
async fn a_foreign_service_with_only_one_sign_never_blocks_763() {
    let fleet = fleet(&[]);
    fleet
        .backend
        .add_foreign_service("labels-only", &["other.managed"], &["ca"]);
    fleet
        .backend
        .add_foreign_service("token-only", &["other.fleet"], &["other-token"]);
    fleet.backend.add_foreign_service("plain", &[], &[]);
    fleet
        .coordinator
        .refuse_another_coordinator()
        .await
        .unwrap();
}

#[tokio::test]
async fn a_guard_service_with_our_own_key_and_a_token_never_blocks_763() {
    let fleet = fleet(&[]);
    fleet.backend.add_foreign_service(
        "depot-guard-w1",
        &["depot.managed", "depot.guard"],
        &["depot-token"],
    );
    fleet
        .coordinator
        .refuse_another_coordinator()
        .await
        .unwrap();
}

#[tokio::test]
async fn an_empty_swarm_starts_763() {
    fleet(&[])
        .coordinator
        .refuse_another_coordinator()
        .await
        .unwrap();
}
