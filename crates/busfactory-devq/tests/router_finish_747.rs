#[path = "common/router_rig_747.rs"]
mod rig;

use busfactory_devq_core::clock::Clock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{Arch, JobId, JobState};
use rig::{pool, size, Pool};

const FINISH: &str = "router = \"finish\"\n";

async fn history_pool(table: &str) -> Pool {
    let pool = pool(table);
    pool.node("amd", Arch::Amd64, size(2, 4));
    pool.only(&["amd"]);
    for n in 0..5 {
        pool.run_for(&format!("amd-{n}"), "lint", 20).await;
    }
    pool.node("arm", Arch::Arm64, size(8, 16));
    pool.only(&["arm"]);
    for n in 0..5 {
        pool.run_for(&format!("arm-{n}"), "lint", 200).await;
    }
    pool.node("amd", Arch::Amd64, size(2, 4));
    pool.only(&["amd"]);
    pool
}

async fn with_blocker(pool: &Pool) -> JobId {
    let blocker = pool.portable("blocker", 2, "lint");
    pool.tick().await;
    assert_eq!(pool.on(blocker).as_deref(), Some("amd"));
    pool.node("arm", Arch::Arm64, size(8, 16));
    pool.clock.advance(5_000);
    blocker
}

#[test]
fn the_finish_router_is_a_setting_that_the_queue_reports_747() {
    let config = DevqConfig::parse("[pool]\nrouter = \"finish\"\n").unwrap();
    assert_eq!(
        serde_json::to_value(config.pool).unwrap()["router"],
        "finish"
    );
}

#[tokio::test]
async fn the_queue_names_the_router_in_force_747() {
    let pool = pool(FINISH);
    assert_eq!(pool.queue().await["router"]["router"], "finish");
}

#[tokio::test]
async fn a_portable_job_waits_for_its_fast_arch_instead_of_taking_the_slow_one_747() {
    let pool = history_pool(FINISH).await;
    let blocker = with_blocker(&pool).await;
    let target = pool.portable("target", 1, "lint");
    pool.tick().await;
    let status = pool.status(target);
    assert_eq!(status.state, JobState::Queued);
    let reason = status.reason.unwrap_or_default();
    assert!(reason.contains("waits for amd"), "{reason}");
    pool.clock.advance(16_000);
    pool.end(blocker);
    pool.tick().await;
    assert_eq!(pool.on(target).as_deref(), Some("amd"));
}

#[tokio::test]
async fn a_job_that_stays_is_counted_and_audited_once_not_once_per_pass_747() {
    let pool = history_pool(FINISH).await;
    with_blocker(&pool).await;
    let target = pool.portable("target", 1, "lint");
    for _ in 0..3 {
        pool.tick().await;
    }
    let found = pool.differences();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].subject, target.to_string());
    assert_eq!(found[0].detail["router"], "finish");
    assert_eq!(found[0].detail["placed"]["node"], serde_json::Value::Null);
    assert_eq!(found[0].detail["other"]["node"], "arm");
    assert_eq!(pool.queue().await["router"]["differed"], 1);
}

#[tokio::test]
async fn a_job_that_stays_does_not_hold_up_the_job_behind_it_747() {
    let pool = history_pool(FINISH).await;
    with_blocker(&pool).await;
    let waiting = pool.portable("waiting", 1, "lint");
    let behind = pool.pinned("behind", 1, "rust-arm64");
    pool.tick().await;
    assert_eq!(pool.status(waiting).state, JobState::Queued);
    assert_eq!(pool.on(behind).as_deref(), Some("arm"));
}

#[tokio::test]
async fn a_pinned_job_never_crosses_to_the_other_arch_747() {
    let pool = history_pool(FINISH).await;
    with_blocker(&pool).await;
    let pinned = pool.pinned("pinned", 2, "rust");
    pool.tick().await;
    assert_eq!(pool.status(pinned).state, JobState::Queued);
}

#[tokio::test]
async fn a_portable_job_takes_the_other_arch_when_its_own_is_full_held_back_or_gone_747() {
    for how in ["full", "held back", "gone"] {
        let pool = pool(FINISH);
        pool.node("amd", Arch::Amd64, size(2, 4));
        match how {
            "full" => {
                pool.portable("fill", 2, "other");
                pool.tick().await;
                pool.node("arm", Arch::Arm64, size(8, 16));
            }
            "held back" => {
                pool.node("arm", Arch::Arm64, size(8, 16));
                pool.coordinator.report_load(
                    "amd",
                    NodeLoad {
                        cpu_pct: 0,
                        io_pct: 90,
                        memory_pct: 1,
                        load1_x100: 100,
                        cpu_busy_pct: None,
                    },
                );
            }
            _ => {
                pool.node("arm", Arch::Arm64, size(8, 16));
                pool.only(&["arm"]);
            }
        }
        let target = pool.portable("target", 1, "other");
        pool.tick().await;
        assert_eq!(pool.on(target).as_deref(), Some("arm"), "{how}");
    }
}

#[tokio::test]
async fn without_history_without_a_load_report_or_with_one_arch_seen_the_job_still_runs_somewhere_747(
) {
    let pool = pool(FINISH);
    pool.node("amd", Arch::Amd64, size(4, 8));
    pool.node("arm", Arch::Arm64, size(8, 16));
    let fresh = pool.portable("fresh", 1, "never-seen");
    pool.tick().await;
    assert!(pool.on(fresh).is_some());
    pool.only(&["amd"]);
    for n in 0..5 {
        pool.run_for(&format!("one-arch-{n}"), "amd-only", 30).await;
    }
    pool.node("arm", Arch::Arm64, size(8, 16));
    pool.only(&["arm"]);
    let carried = pool.portable("carried", 1, "amd-only");
    pool.tick().await;
    assert_eq!(pool.on(carried).as_deref(), Some("arm"));
}

#[tokio::test]
async fn a_waiting_job_shows_what_each_node_would_cost_in_status_and_in_the_queue_747() {
    let pool = history_pool(FINISH).await;
    with_blocker(&pool).await;
    pool.portable("fill-arm", 8, "lint");
    pool.tick().await;
    let waiting = pool.portable("waiting", 1, "lint");
    pool.tick().await;
    let status = serde_json::to_value(pool.status(waiting)).unwrap();
    let nodes = status["placement"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    for node in nodes {
        let terms = &node["finish"];
        let field = |name: &str| terms[name].as_u64().unwrap();
        let slowed = (field("run_seconds") * field("slowdown_permille") + 500) / 1000;
        assert_eq!(
            field("finish_seconds"),
            field("wait_seconds") + slowed + field("cold_seconds"),
            "{node}"
        );
        assert!(field("slowdown_permille") >= 1000, "{node}");
    }
    let amd = nodes.iter().find(|n| n["worker"] == "amd").unwrap();
    assert_eq!(amd["finish"]["run_seconds"], 20);
    assert!(amd["finish"]["wait_seconds"].as_u64().unwrap() > 0);
    let queue = pool.queue().await;
    let head = queue["head"]["nodes"].as_array().unwrap();
    assert!(head.iter().all(|n| n["finish"].is_object()), "{head:?}");
}

async fn warm_and_cold_pool(blocker_class: &str) -> (Pool, JobId) {
    let pool = pool(FINISH);
    pool.node("warm", Arch::Amd64, size(2, 4));
    pool.node("cold", Arch::Amd64, size(2, 4));
    pool.only(&["warm"]);
    let mut runs = Vec::new();
    for n in 0..4 {
        runs.push((
            pool.run_for(&format!("cold-{n}"), "keyed", 200).await,
            "cold",
        ));
    }
    for n in 0..8 {
        runs.push((
            pool.run_for(&format!("warm-{n}"), "keyed", 60).await,
            "warm",
        ));
    }
    for n in 0..5 {
        pool.run_for(&format!("slow-{n}"), "slow", 400).await;
    }
    for (job, start) in runs {
        pool.mark_runs(job, start);
    }
    let pool = pool.reopen();
    pool.seed_holder("feature-x", "warm");
    let blocker = pool.portable("blocker", 2, blocker_class);
    pool.tick().await;
    assert_eq!(pool.on(blocker).as_deref(), Some("warm"));
    pool.node("cold", Arch::Amd64, size(2, 4));
    pool.clock.advance(5_000);
    let target = pool.keyed("target", "keyed", "feature-x");
    pool.tick().await;
    (pool, target)
}

#[tokio::test]
async fn a_warm_key_waits_for_its_node_when_the_wait_is_short_747() {
    let (pool, target) = warm_and_cold_pool("keyed").await;
    assert_eq!(pool.status(target).state, JobState::Queued);
    pool.clock.advance(20_000);
    pool.tick().await;
    assert_eq!(pool.status(target).state, JobState::Queued);
}

#[tokio::test]
async fn a_warm_key_moves_to_a_cold_node_when_the_wait_is_long_747() {
    let (pool, target) = warm_and_cold_pool("slow").await;
    assert_eq!(pool.on(target).as_deref(), Some("cold"));
}

async fn head_start(router: &str) -> u64 {
    let pool = history_pool(&format!("router = \"{router}\"\n")).await;
    let blocker = with_blocker(&pool).await;
    let small = pool.pinned("small", 1, "rust-arm64");
    pool.tick().await;
    let head = pool.portable("head", 8, "lint");
    pool.clock.advance(1_000);
    let behind = pool.portable("behind", 1, "lint");
    pool.tick().await;
    assert_eq!(pool.status(head).state, JobState::Queued);
    assert_eq!(pool.status(behind).state, JobState::Queued);
    let started = pool.clock.now_ms();
    pool.clock.advance(30_000);
    pool.end(small);
    pool.end(blocker);
    pool.tick().await;
    assert_eq!(pool.on(head).as_deref(), Some("arm"));
    pool.clock.now_ms() - started
}

#[tokio::test]
async fn a_big_job_at_the_head_starts_no_later_than_under_the_room_rule_747() {
    assert!(head_start("finish").await <= head_start("room").await);
}
