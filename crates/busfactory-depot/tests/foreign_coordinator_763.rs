#[path = "common/pool_rig.rs"]
mod pool_rig;

use pool_rig::pool;

#[tokio::test]
async fn a_service_with_another_managed_label_and_a_token_secret_stops_the_start_763() {
    let pool = pool(&[]);
    pool.backend.add_foreign_service(
        "other-run-1",
        &["other.managed", "other.pool"],
        &["other-token"],
    );
    pool.backend.add_foreign_service(
        "other-run-2",
        &["x.managed"],
        &["a-token", "ca"],
    );
    let refused = pool.coordinator.refuse_another_coordinator().await.unwrap_err();
    assert!(refused.message.contains("other-run-1"), "{}", refused.message);
    assert!(refused.message.contains("other-run-2"), "{}", refused.message);
    assert!(refused.message.contains("drained first"), "{}", refused.message);
}

#[tokio::test]
async fn only_the_services_with_both_signs_are_named_763() {
    let pool = pool(&[]);
    pool.backend.add_foreign_service("bad", &["other.managed"], &["other-token"]);
    pool.backend.add_foreign_service("labels-only", &["other.managed"], &["ca"]);
    let refused = pool.coordinator.refuse_another_coordinator().await.unwrap_err();
    assert!(refused.message.contains("bad"));
    assert!(!refused.message.contains("labels-only"));
}

#[tokio::test]
async fn a_foreign_service_with_only_one_sign_never_blocks_763() {
    let pool = pool(&[]);
    pool.backend.add_foreign_service("labels-only", &["other.managed"], &["ca"]);
    pool.backend.add_foreign_service("token-only", &["other.pool"], &["other-token"]);
    pool.backend.add_foreign_service("plain", &[], &[]);
    pool.coordinator.refuse_another_coordinator().await.unwrap();
}

#[tokio::test]
async fn a_guard_service_with_our_own_key_and_a_token_never_blocks_763() {
    let pool = pool(&[]);
    pool.backend.add_foreign_service(
        "depot-guard-w1",
        &["depot.managed", "depot.guard"],
        &["depot-token"],
    );
    pool.coordinator.refuse_another_coordinator().await.unwrap();
}

#[tokio::test]
async fn an_empty_swarm_starts_763() {
    pool(&[]).coordinator.refuse_another_coordinator().await.unwrap();
}
