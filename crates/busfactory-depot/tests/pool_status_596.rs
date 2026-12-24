#[path = "common/pool_rig.rs"]
mod pool_rig;

use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::report::{FinalReport, Termination};
use busfactory_depot_core::JobState;
use pool_rig::{alice, pool, size, GIB};

#[tokio::test]
async fn the_pool_status_counts_the_queue_and_times_the_waits_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    let a = pool.submit("a", 2);
    let _b = pool.submit("b", 2);
    let _c = pool.submit("c", 2);
    pool.tick().await;
    pool.clock.advance(300_000);
    pool.finish(a).await;
    let d = pool.submit("d", 4);
    pool.clock.advance(120_000);

    let status = pool.coordinator.pool_status().await;
    let states: Vec<_> = [a, _b, _c, d].iter().map(|j| pool.state(*j)).collect();
    let held = status.queue.get("running").unwrap_or(&0) + status.queue.get("starting").unwrap_or(&0);
    assert_eq!(held, 2, "{:?} {:?}", status.queue, states);
    assert_eq!(status.queue.get("queued"), Some(&1), "{:?}", status.queue);
    assert_eq!(status.oldest_pending_age_ms, Some(120_000));
    assert_eq!(
        (status.queue_wait_ms_hour.count, status.queue_wait_ms_hour.p50, status.queue_wait_ms_hour.p95),
        (3, 0, 300_000)
    );
    assert_eq!(status.queue_wait_ms_day, status.queue_wait_ms_hour);
    assert_eq!(
        (status.run_time_ms_hour.count, status.run_time_ms_hour.p50, status.run_time_ms_hour.p95),
        (1, 300_000, 300_000)
    );
    assert_eq!(status.cancelled_before_start_day, 0);

    pool.coordinator.cancel(&alice(), d).unwrap();
    pool.tick().await;
    assert_eq!(pool.state(d), JobState::Cancelled);
    let status = pool.coordinator.pool_status().await;
    assert_eq!(status.cancelled_before_start_day, 1);
    assert_eq!(status.queue.get("queued"), None);
    assert_eq!(status.oldest_pending_age_ms, None);
}

#[tokio::test]
async fn waits_older_than_the_window_leave_the_hour_but_stay_in_the_day_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    let a = pool.submit("a", 2);
    pool.tick().await;
    pool.finish(a).await;
    pool.clock.advance(2 * 3600 * 1000);
    let status = pool.coordinator.pool_status().await;
    assert_eq!(status.run_time_ms_hour.count, 0);
    assert_eq!(status.run_time_ms_day.count, 1);
    pool.clock.advance(23 * 3600 * 1000);
    assert_eq!(pool.coordinator.pool_status().await.run_time_ms_day.count, 0);
}

#[tokio::test]
async fn removals_that_will_not_go_are_counted_once_past_the_stop_grace_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    let a = pool.submit("a", 2);
    pool.tick().await;
    assert_eq!(pool.coordinator.pool_status().await.stuck_removals, 0);
    pool.backend.set_removals_fail(true);
    pool.finish(a).await;
    assert_eq!(pool.coordinator.pool_status().await.stuck_removals, 0);
    pool.clock.advance(121_000);
    pool.tick().await;
    assert!(pool.coordinator.pool_status().await.stuck_removals >= 1);
}

#[tokio::test]
async fn the_status_shows_how_long_a_pass_took_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    assert_eq!(pool.coordinator.pool_status().await.pass_duration_ms, None);
    pool.tick().await;
    assert!(pool.coordinator.pool_status().await.pass_duration_ms.is_some());
}

#[tokio::test]
async fn each_worker_says_which_resource_binds_first_596() {
    let pool = pool(&[("w1", size(8, 64))]);
    pool.submit("a", 2);
    pool.tick().await;
    let status = pool.coordinator.pool_status().await;
    assert_eq!(status.workers.len(), 1);
    let worker = &status.workers[0];
    assert_eq!(worker.hostname, "w1");
    assert_eq!(worker.capacity, size(8, 64));
    assert_eq!(worker.reserved, Some(size(2, 1)));
    assert_eq!(worker.binds_first.as_deref(), Some("cpu"));

    let mut heavy = pool_rig::request("heavy", 1);
    heavy.resources.memory_bytes = 60 * GIB;
    pool.coordinator.submit(&alice(), &heavy).unwrap();
    pool.tick().await;
    let status = pool.coordinator.pool_status().await;
    assert_eq!(status.workers[0].binds_first.as_deref(), Some("memory"));
}

#[tokio::test]
async fn the_peak_memory_a_job_reached_is_set_against_what_it_reserved_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    let a = pool.submit("a", 2);
    pool.tick().await;
    let job = pool.coordinator.status(&alice(), a).unwrap();
    let report = FinalReport {
        job_id: job.id,
        attempt_id: job.attempt.id,
        termination: Termination::Exited,
        command_exit_code: Some(0),
        signal: None,
        started_at_ms: 1,
        finished_at_ms: 2,
        last_log_seq: 0,
        logs_truncated: false,
        artifacts: Vec::new(),
        missing_artifacts: Vec::new(),
        oom_killed: false,
        peak_memory_bytes: Some(GIB / 2),
        peak_anon_bytes: None,
        cache: None,
        keep: None,
        cpu_usec: None,
        memory_stall_percent: None,
        refault_bytes: None,
        message: None,
        collection_error: None,
    };
    pool.coordinator.runner_report(&job, &report).unwrap();
    pool.backend.finish(&service_name("local", a, 1), 0);
    pool.tick().await;
    let spread = pool.coordinator.pool_status().await.memory_peak_percent_of_reserved_day;
    assert_eq!((spread.count, spread.p50, spread.p95), (1, 50, 50));
}
