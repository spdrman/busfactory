#[path = "common/pool_rig.rs"]
mod pool_rig;

use busfactory_depot_core::WorkerInfo;
use pool_rig::{pool, size, Pool};

const HOUR_MS: u64 = 3600 * 1000;

fn host(id: &str, hostname: &str) -> WorkerInfo {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "hostname": hostname,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 8u64 << 30},
        "reserved": null,
        "observed_at_ms": pool_rig::START,
    }))
    .unwrap()
}

async fn step(pool: &Pool) {
    pool.clock.advance(HOUR_MS);
    pool.tick().await;
}

fn rejoins(pool: &Pool) -> Vec<busfactory_depot::audit::Entry> {
    pool.coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "node_rejoined")
        .collect()
}

#[tokio::test]
async fn a_node_that_rejoins_under_a_new_id_is_no_longer_listed_as_gone_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("old-id");
    step(&pool).await;
    assert_eq!(pool.coordinator.workers().await.gone.len(), 1);

    pool.backend.add_worker_info(host("new-id", "MARS"));
    step(&pool).await;
    let back = pool.coordinator.workers().await;
    assert!(back.gone.is_empty(), "{:?}", back.gone);
    assert_eq!(back.workers.len(), 1);
}

#[tokio::test]
async fn the_rejoin_is_said_once_with_the_new_id_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("old-id");
    step(&pool).await;
    pool.backend.add_worker_info(host("new-id", "MARS"));
    step(&pool).await;
    step(&pool).await;
    step(&pool).await;

    let said = rejoins(&pool);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].subject, "MARS");
    assert_eq!(said[0].detail["old_id"], "old-id");
    assert_eq!(said[0].detail["new_id"], "new-id");
}

#[tokio::test]
async fn a_rejoined_node_that_leaves_again_is_listed_once_under_its_latest_id_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("old-id");
    step(&pool).await;
    pool.backend.add_worker_info(host("new-id", "MARS"));
    step(&pool).await;
    pool.backend.remove_worker("new-id");
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "new-id");
    assert_eq!(later.gone[0].hostname, "MARS");
}

#[tokio::test]
async fn two_nodes_that_share_a_hostname_are_not_a_rejoin_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("first", "colima"));
    pool.backend.add_worker_info(host("second", "colima"));
    pool.tick().await;
    pool.backend.remove_worker("first");
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "first");
    assert!(rejoins(&pool).is_empty());
}

#[tokio::test]
async fn one_rejoin_clears_one_gone_node_of_a_shared_hostname_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("a", "colima"));
    pool.backend.add_worker_info(host("b", "colima"));
    pool.tick().await;
    pool.backend.remove_worker("a");
    step(&pool).await;
    pool.backend.remove_worker("b");
    step(&pool).await;
    assert_eq!(pool.coordinator.workers().await.gone.len(), 2);
    pool.backend.add_worker_info(host("c", "colima"));
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert_eq!(later.gone.len(), 1, "{:?}", later.gone);
    assert_eq!(later.gone[0].id, "a");
    assert_eq!(rejoins(&pool).len(), 1);
}

#[tokio::test]
async fn a_node_with_another_hostname_clears_nothing_744() {
    let pool = pool(&[("w1", size(4, 8))]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("old-id");
    step(&pool).await;
    pool.backend.add_worker_info(host("other-id", "HIGARA"));
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert_eq!(later.gone.len(), 1);
    assert_eq!(later.gone[0].hostname, "MARS");
    assert!(rejoins(&pool).is_empty());
}

#[tokio::test]
async fn a_node_that_returns_under_its_own_id_is_not_called_a_rejoin_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("same-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("same-id");
    step(&pool).await;
    pool.backend.add_worker_info(host("same-id", "MARS"));
    step(&pool).await;

    assert!(pool.coordinator.workers().await.gone.is_empty());
    assert!(rejoins(&pool).is_empty());
}

#[tokio::test]
async fn a_node_that_leaves_and_rejoins_between_two_looks_is_not_listed_as_gone_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend.remove_worker("old-id");
    pool.backend.add_worker_info(host("new-id", "MARS"));
    step(&pool).await;

    assert!(pool.coordinator.workers().await.gone.is_empty());
    let said = rejoins(&pool);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].detail["old_id"], "old-id");
}

#[tokio::test]
async fn a_down_record_removed_after_the_host_rejoined_is_not_listed_as_gone_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("old-id", "MARS"));
    pool.tick().await;
    pool.backend
        .set_availability("old-id", busfactory_depot_core::Availability::Down);
    step(&pool).await;
    pool.backend.add_worker_info(host("new-id", "MARS"));
    step(&pool).await;
    assert!(rejoins(&pool).is_empty());
    pool.backend.remove_worker("old-id");
    step(&pool).await;
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert!(later.gone.is_empty(), "{:?}", later.gone);
    let said = rejoins(&pool);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].detail["old_id"], "old-id");
    assert_eq!(said[0].detail["new_id"], "new-id");
}

#[tokio::test]
async fn a_newcomer_beside_two_live_nodes_of_its_hostname_clears_nothing_744() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(host("first", "colima"));
    pool.backend.add_worker_info(host("second", "colima"));
    pool.tick().await;
    pool.backend.add_worker_info(host("third", "colima"));
    step(&pool).await;

    let later = pool.coordinator.workers().await;
    assert_eq!(later.workers.len(), 3);
    assert!(later.gone.is_empty());
    assert!(rejoins(&pool).is_empty());
}
