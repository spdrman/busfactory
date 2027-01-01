#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::collections::BTreeMap;
use std::net::SocketAddr;

use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::api::SeriesResponse;
use busfactory_depot_core::clock::{Clock, FakeClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::stats::State;
use busfactory_depot_core::{PassengerState, ResourceRequest, TicketId};
use fleet_rig::{alice, fleet, size, token, Fleet, GIB, START};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ALIGNED_MS: u64 = 1_800_000_000_000;

fn align(fleet: &Fleet) {
    fleet.clock.advance(ALIGNED_MS + 40_000 - START);
}

fn next_minute(fleet: &Fleet) {
    let now = fleet.clock.now_ms();
    fleet.clock.advance(60_000 - now % 60_000 + 1_000);
}

fn minute_of(fleet: &Fleet) -> u64 {
    fleet.clock.now_ms() / 60_000 * 60_000
}

fn sum(series: &SeriesResponse, pick: fn(&busfactory_depot_core::stats::Bucket) -> u32) -> u32 {
    series.points.iter().map(pick).sum()
}

fn series(fleet: &Fleet, window: &str) -> SeriesResponse {
    fleet.coordinator.series(window, None).unwrap()
}

fn custom(config: &str, buses: &[(&str, u64)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(START));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, cpus) in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 64 * GIB,
            },
        );
    }
    let mut config = DepotConfig::parse(config).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        dir,
        clock,
        backend,
        coordinator,
    }
}

fn submit_to(fleet: &Fleet, key: &str, queue: &str, cpus: u64) -> TicketId {
    let mut wanted = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 3600,
        "idempotency_key": key,
    });
    if !queue.is_empty() {
        wanted["queue"] = json!(queue);
    }
    fleet
        .coordinator
        .submit(&alice(), &serde_json::from_value(wanted).unwrap())
        .unwrap()
        .ticket_id
}

const BENCH: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
"#;

const CAPPED: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.default]
max_running = 1

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
"#;

const LENDING: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
lend_to = ["default"]
reclaim_grace_seconds = 120
settle_seconds = 30
"#;

async fn every_minute_for(fleet: &Fleet, minutes: u32) -> Vec<(State, BTreeMap<String, State>)> {
    let mut seen = Vec::new();
    for _ in 0..minutes {
        fleet.clock.advance(60_000);
        fleet.tick().await;
        fleet.coordinator.sample().unwrap();
        let load = fleet.coordinator.queue().await.unwrap().load.unwrap();
        seen.push((
            load.state,
            load.queues
                .iter()
                .map(|(n, q)| (n.clone(), q.state))
                .collect(),
        ));
    }
    seen
}

#[tokio::test]
async fn three_accepted_and_two_finished_in_one_minute_are_in_that_bucket_993() {
    let fleet = fleet(&[("w1", size(8, 32))]);
    align(&fleet);
    let a = fleet.submit("a", 1);
    let b = fleet.submit("b", 1);
    fleet.submit("c", 1);
    fleet.tick().await;
    fleet.finish(a).await;
    fleet.finish(b).await;
    let minute = minute_of(&fleet);
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();

    let hour = series(&fleet, "1h");
    let point = hour.points.iter().find(|p| p.at_ms == minute).unwrap();
    assert_eq!((point.accepted, point.finished, point.succeeded), (3, 2, 2));
    for (window, points, step) in [
        ("1h", 60, 60_000),
        ("6h", 72, 300_000),
        ("24h", 96, 900_000),
    ] {
        let wide = series(&fleet, window);
        assert_eq!(wide.points.len(), points, "{window}");
        assert_eq!(wide.step_ms, step, "{window}");
        assert_eq!(sum(&wide, |p| p.accepted), 3, "{window}");
        assert_eq!(sum(&wide, |p| p.finished), 2, "{window}");
    }
}

#[tokio::test]
async fn after_a_restart_the_counts_are_the_journals_and_the_bus_levels_have_a_gap_993() {
    let fleet = fleet(&[("w1", size(8, 32))]);
    align(&fleet);
    let a = fleet.submit("a", 1);
    fleet.submit("b", 1);
    fleet.tick().await;
    fleet.finish(a).await;
    next_minute(&fleet);
    fleet.tick().await;
    fleet.coordinator.sample().unwrap();
    let counts = |s: &SeriesResponse| -> Vec<(u64, u32, u32)> {
        s.points
            .iter()
            .map(|p| (p.at_ms, p.accepted, p.finished))
            .collect()
    };
    let before = series(&fleet, "1h");
    let sampled_minute = before.points.last().unwrap().at_ms;
    assert!(!before.buses["w1"].last().unwrap().partial);

    let Fleet {
        dir,
        clock,
        backend,
        coordinator,
    } = fleet;
    drop(coordinator);
    clock.advance(180_000);
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let again = Fleet {
        coordinator: Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap(),
        dir,
        clock,
        backend,
    };
    again.tick().await;
    next_minute(&again);
    again.coordinator.sample().unwrap();
    let after = series(&again, "1h");

    let oldest = after.points[0].at_ms;
    let kept: Vec<_> = counts(&before)
        .into_iter()
        .filter(|(at, ..)| *at >= oldest)
        .collect();
    assert!(kept.iter().any(|(_, accepted, _)| *accepted == 2));
    for expected in kept {
        assert!(counts(&after).contains(&expected), "{expected:?}");
    }
    let bus = &after.buses["w1"];
    assert!(!bus.last().unwrap().partial);
    let gap = bus.iter().find(|p| p.at_ms == sampled_minute).unwrap();
    assert!(gap.partial);
}

#[tokio::test]
async fn status_queue_and_the_last_point_are_one_value_for_one_tick_993() {
    let fleet = fleet(&[("w1", size(2, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.submit("b", 1);
    fleet.submit("c", 1);
    fleet.tick().await;
    assert!(fleet.coordinator.fleet_status().await.load.is_none());
    assert!(fleet.coordinator.queue().await.unwrap().load.is_none());
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();

    let status = fleet.coordinator.fleet_status().await.load.unwrap();
    let queue = fleet.coordinator.queue().await.unwrap().load.unwrap();
    assert_eq!(status, queue);
    let last = series(&fleet, "1h").points.pop().unwrap();
    assert_eq!(status.in_system, last.in_system.last);
    assert_eq!(status.queued, last.queued.last);
    assert_eq!(status.running, last.running.last);
    assert_eq!(status.waiting_for_room, last.waiting_for_room.last);
    assert_eq!((status.in_system, status.running, status.queued), (3, 2, 1));
    assert_eq!(status.queues["default"].running, 2);
}

#[tokio::test]
async fn a_retried_passenger_is_accepted_once_and_its_first_trip_is_requeued_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    let a = fleet.submit("a", 1);
    fleet.tick().await;
    fleet.backend.finish(&service_name("local", a, 1), 1);
    fleet.tick().await;
    assert_eq!(fleet.state(a), PassengerState::Failed);
    fleet.coordinator.retry(&alice(), a, false).unwrap();
    fleet.tick().await;
    fleet.backend.finish(&service_name("local", a, 2), 0);
    fleet.tick().await;
    assert_eq!(fleet.state(a), PassengerState::Succeeded);
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();

    let hour = series(&fleet, "1h");
    assert_eq!(sum(&hour, |p| p.accepted), 1);
    assert_eq!(sum(&hour, |p| p.finished), 1);
    assert_eq!(sum(&hour, |p| p.succeeded), 1);
    assert_eq!(sum(&hour, |p| p.requeued), 1);
}

#[tokio::test]
async fn a_bench_queue_of_three_behind_one_at_a_time_reports_held_not_overloaded_993() {
    let fleet = custom(BENCH, &[("plain", 1), ("colima", 4)]);
    align(&fleet);
    for key in ["x", "y", "z"] {
        submit_to(&fleet, key, "bench", 1);
    }
    fleet.tick().await;
    let seen = every_minute_for(&fleet, 20).await;
    assert!(seen
        .iter()
        .all(|(fleet_state, queues)| *fleet_state != State::Overloaded
            && queues["bench"] != State::Overloaded));
    let last = seen.last().unwrap();
    assert_eq!(last.1["bench"], State::Held);
    let load = fleet.coordinator.queue().await.unwrap().load.unwrap();
    assert_eq!(load.queues["bench"].waiting_by_rule, 2);
    assert_eq!(load.queues["bench"].waiting_for_room, 0);
}

#[tokio::test]
async fn a_bench_queue_behind_a_paused_bus_reports_held_993() {
    let fleet = custom(BENCH, &[("plain", 1), ("colima", 4)]);
    align(&fleet);
    let operator = busfactory_depot::auth::Principal {
        name: "op".into(),
        operator: true,
    };
    fleet
        .coordinator
        .set_bus(
            &operator,
            "colima",
            &BusChange {
                standing: Standing::Maintenance,
                why: "benchmark window".into(),
                now: false,
            },
        )
        .await
        .unwrap();
    for key in ["x", "y", "z"] {
        submit_to(&fleet, key, "bench", 1);
    }
    fleet.tick().await;
    let seen = every_minute_for(&fleet, 20).await;
    assert!(seen
        .iter()
        .all(|(fleet_state, queues)| *fleet_state != State::Overloaded
            && queues["bench"] != State::Overloaded));
    assert_eq!(seen.last().unwrap().1["bench"], State::Held);
    let load = fleet.coordinator.queue().await.unwrap().load.unwrap();
    assert_eq!(load.queues["bench"].waiting_by_rule, 3);
}

#[tokio::test]
async fn a_queue_at_its_running_cap_does_not_report_overloaded_993() {
    let fleet = custom(CAPPED, &[("plain", 4), ("colima", 4)]);
    align(&fleet);
    for key in ["a", "b", "c", "d"] {
        submit_to(&fleet, key, "", 1);
    }
    fleet.tick().await;
    let seen = every_minute_for(&fleet, 20).await;
    assert!(seen
        .iter()
        .all(|(fleet_state, queues)| *fleet_state != State::Overloaded
            && queues["default"] != State::Overloaded));
    assert_eq!(seen.last().unwrap().1["default"], State::Held);
    let load = fleet.coordinator.queue().await.unwrap().load.unwrap();
    assert_eq!(load.queues["default"].running, 1);
    assert_eq!(load.queues["default"].waiting_by_rule, 3);
}

#[tokio::test]
async fn a_lent_bus_counts_once_in_the_fleet_total_993() {
    let fleet = custom(LENDING, &[("plain", 1), ("colima", 4)]);
    align(&fleet);
    let on_plain = submit_to(&fleet, "on-plain", "", 1);
    let borrower = submit_to(&fleet, "borrower", "", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(on_plain), PassengerState::Running);
    assert_eq!(fleet.state(borrower), PassengerState::Running);
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();

    let status = fleet.coordinator.fleet_status().await;
    let load = status.load.unwrap();
    assert_eq!(load.running, 2);
    let per_queue: u32 = load.queues.values().map(|q| q.running).sum();
    assert_eq!(per_queue, load.running);
    assert_eq!(load.queues["default"].running, 2);
    assert_eq!(status.buses.iter().filter(|b| b.id == "colima").count(), 1);
    assert_eq!(series(&fleet, "1h").points.last().unwrap().running.last, 2);
}

#[tokio::test]
async fn two_hundred_status_requests_between_two_ticks_read_the_cache_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.submit("b", 1);
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let first = fleet.coordinator.fleet_status().await;
    fleet.submit("late", 1);
    fleet.tick().await;
    for _ in 0..200 {
        let again = fleet.coordinator.fleet_status().await;
        assert_eq!(again.queue, first.queue);
        assert_eq!(again.load, first.load);
        assert_eq!(again.still_waiting, first.still_waiting);
    }
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let after = fleet.coordinator.fleet_status().await;
    assert_eq!(after.load.unwrap().in_system, 3);
}

#[tokio::test]
async fn the_tick_writes_nothing_to_the_journal_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.tick().await;
    next_minute(&fleet);
    let watcher = Connection::open(fleet.dir.path().join("state").join("journal.sqlite")).unwrap();
    let version = |db: &Connection| -> i64 {
        db.query_row("PRAGMA data_version", [], |r| r.get(0))
            .unwrap()
    };
    watcher
        .query_row("SELECT COUNT(*) FROM passengers", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    let before = version(&watcher);
    fleet.coordinator.sample().unwrap();
    assert!(fleet.coordinator.fleet_status().await.load.is_some());
    watcher
        .query_row("SELECT COUNT(*) FROM passengers", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(version(&watcher), before);
}

#[tokio::test]
async fn an_outage_in_the_journal_marks_the_buckets_it_overlaps_partial_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.tick().await;
    let outage_from = minute_of(&fleet) - 5 * 60_000 + 10_000;
    let outage_to = outage_from + 100_000;
    Connection::open(fleet.dir.path().join("state").join("journal.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            [format!("outage:{outage_from:020}"), outage_to.to_string()],
        )
        .unwrap();
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let hour = series(&fleet, "1h");
    let partial: Vec<u64> = hour
        .points
        .iter()
        .filter(|p| p.partial)
        .map(|p| p.at_ms)
        .collect();
    let first = outage_from / 60_000 * 60_000;
    assert_eq!(partial, [first, first + 60_000]);
}

async fn send(address: SocketAddr, path: &str, who: &str) -> (u16, Value) {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let authorization = if who.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {}\r\n", token(who))
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: fleet\r\ndepot-protocol: 3\r\n{authorization}Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let status = reply.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = reply.split("\r\n\r\n").nth(1).unwrap_or_default();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_series_route_checks_the_window_the_queue_and_the_principal_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let address = fleet.serve().await;

    let (status, body) = send(address, "/v1/series?window=6h", "alice").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["points"].as_array().unwrap().len(), 72);
    assert_eq!(body["step_ms"], 300_000);
    let (status, body) = send(address, "/v1/series", "alice").await;
    assert_eq!(status, 200);
    assert_eq!(body["points"].as_array().unwrap().len(), 60);
    let (status, body) = send(address, "/v1/series?window=default", "alice").await;
    assert_eq!(status, 400, "{body}");
    assert!(body["message"].as_str().unwrap().contains("1h"), "{body}");
    let (status, _) = send(address, "/v1/series?window=7d", "alice").await;
    assert_eq!(status, 400);
    let (status, body) = send(address, "/v1/series?queue=nowhere", "alice").await;
    assert_eq!(status, 404, "{body}");
    let (status, body) = send(address, "/v1/series?queue=default", "alice").await;
    assert_eq!(status, 200);
    assert_eq!(body["queue"], "default");
    let (status, _) = send(address, "/v1/series", "").await;
    assert_eq!(status, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_client_reads_the_status_and_the_queue_that_now_carry_load_993() {
    #[derive(serde::Deserialize)]
    struct OldStatus {
        queue: BTreeMap<String, u32>,
        oldest_pending_age_ms: Option<u64>,
        queue_wait_ms_hour: busfactory_depot_core::api::Spread,
        run_time_ms_day: busfactory_depot_core::api::Spread,
        cancelled_before_start_day: u32,
        buses: Vec<Value>,
    }
    #[derive(serde::Deserialize)]
    struct OldQueue {
        queued: u32,
        outstanding: u32,
        startable_within_timeout: u32,
    }
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.submit("a", 1);
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let address = fleet.serve().await;

    let (status, body) = send(address, "/v1/fleet", "op").await;
    assert_eq!(status, 200);
    assert_eq!(body["load"]["state"], "ok");
    assert_eq!(body["load"]["queues"]["default"]["running"], 1);
    let old: OldStatus = serde_json::from_value(body).unwrap();
    assert_eq!(old.queue.get("running"), Some(&1));
    assert_eq!(old.buses.len(), 1);
    let _ = (
        old.oldest_pending_age_ms,
        old.queue_wait_ms_hour,
        old.run_time_ms_day,
        old.cancelled_before_start_day,
    );

    let (status, body) = send(address, "/v1/queue", "alice").await;
    assert_eq!(status, 200);
    assert_eq!(body["load"]["queues"]["default"]["in_system"], 1);
    let old: OldQueue = serde_json::from_value(body).unwrap();
    assert_eq!((old.queued, old.outstanding), (0, 1));
    let _ = old.startable_within_timeout;
}

#[tokio::test]
async fn a_retry_a_tick_after_the_failure_is_counted_once_and_the_first_trip_requeued_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    let a = fleet.submit("a", 1);
    fleet.tick().await;
    fleet.backend.finish(&service_name("local", a, 1), 1);
    fleet.tick().await;
    assert_eq!(fleet.state(a), PassengerState::Failed);
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    fleet.coordinator.retry(&alice(), a, false).unwrap();
    fleet.tick().await;
    fleet.backend.finish(&service_name("local", a, 2), 0);
    fleet.tick().await;
    assert_eq!(fleet.state(a), PassengerState::Succeeded);
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();

    let hour = series(&fleet, "1h");
    assert_eq!(sum(&hour, |p| p.accepted), 1);
    assert_eq!(sum(&hour, |p| p.finished), 1);
    assert_eq!(sum(&hour, |p| p.succeeded), 1);
    assert_eq!(sum(&hour, |p| p.requeued), 1);
    assert_eq!(hour.points.last().unwrap().in_system.last, 0);
    assert_eq!(
        fleet
            .coordinator
            .queue()
            .await
            .unwrap()
            .load
            .unwrap()
            .in_system,
        0
    );
}

#[tokio::test]
async fn the_live_series_equals_a_replay_of_the_same_journal_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    let a = fleet.submit("a", 1);
    let b = fleet.submit("b", 1);
    let c = fleet.submit("c", 1);
    fleet.tick().await;
    fleet.backend.finish(&service_name("local", a, 1), 1);
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    fleet.coordinator.cancel(&alice(), c).unwrap();
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    fleet.coordinator.retry(&alice(), a, false).unwrap();
    fleet.tick().await;
    fleet.finish(b).await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    fleet.backend.finish(&service_name("local", a, 2), 0);
    fleet.tick().await;
    next_minute(&fleet);
    fleet.coordinator.sample().unwrap();
    let live = series(&fleet, "24h");
    let live_hour = series(&fleet, "1h");

    let Fleet {
        dir,
        clock,
        backend,
        coordinator,
    } = fleet;
    drop(coordinator);
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let again = Fleet {
        coordinator: Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap(),
        dir,
        clock,
        backend,
    };
    again.coordinator.sample().unwrap();
    assert_eq!(series(&again, "24h").points, live.points);
    assert_eq!(series(&again, "1h").points, live_hour.points);
    assert_eq!(sum(&live_hour, |p| p.accepted), 3);
    assert_eq!(sum(&live_hour, |p| p.requeued), 1);
}

#[tokio::test]
async fn the_six_and_twenty_four_hour_points_sit_on_step_edges_and_the_open_one_is_partial_993() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    align(&fleet);
    fleet.clock.advance(3 * 60_000);
    fleet.coordinator.sample().unwrap();
    for (window, step) in [("6h", 5 * 60_000), ("24h", 15 * 60_000)] {
        let before = series(&fleet, window);
        assert!(
            before.points.iter().all(|p| p.at_ms % step == 0),
            "{window}"
        );
        assert!(before.points.last().unwrap().partial, "{window}");
        next_minute(&fleet);
        fleet.coordinator.sample().unwrap();
        let after = series(&fleet, window);
        let shared = after
            .points
            .iter()
            .filter(|p| before.points.iter().any(|b| b.at_ms == p.at_ms))
            .count();
        assert!(shared >= before.points.len() - 1, "{window}");
    }
}
