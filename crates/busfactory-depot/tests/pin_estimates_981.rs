#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot::tuning::profile_text;
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::clock::Clock;
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{fleet, operator, request, Fleet};
use rusqlite::Connection;

const HISTORY: &str = "[profiles.hist]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 600\ndisk_use = \"light\"\nestimate = \"history\"\n";

async fn history_fleet(extra: &str) -> Fleet {
    fleet(&[("mars", Arch::Amd64, 16)], &format!("{HISTORY}{extra}")).await
}

fn hist(key: &str) -> serde_json::Value {
    let mut wanted = request(key, Arch::Amd64, 1, 600);
    wanted["profile"] = "hist".into();
    wanted
}

async fn run_for(fleet: &Fleet, wanted: serde_json::Value, seconds: u64, exit: i32) -> TicketId {
    let id = fleet.send(wanted);
    fleet.tick().await;
    fleet.advance_seconds(seconds);
    fleet.backend.finish(&service_name("local", id, 1), exit);
    fleet.tick().await;
    id
}

async fn runs(fleet: &Fleet, label: &str, count: usize, seconds: u64, exit: i32) {
    for n in 0..count {
        run_for(fleet, hist(&format!("{label}-{n}")), seconds, exit).await;
    }
}

fn journal(fleet: &Fleet) -> Connection {
    Connection::open(fleet.config.server.state_dir.join("journal.sqlite")).unwrap()
}

fn expected_run_ms(fleet: &Fleet, id: TicketId) -> Option<i64> {
    journal(fleet)
        .query_row(
            "SELECT expected_run_ms FROM passengers WHERE id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn twenty_finished_runs_give_a_history_estimate_at_p90_frozen_at_submit_981() {
    let fleet = history_fleet("").await;
    for n in 1..=20u64 {
        run_for(&fleet, hist(&format!("r{n}")), n * 10, 0).await;
    }
    fleet.coordinator.refresh_run_times().unwrap();
    let first = fleet.send(hist("after"));
    let estimate = fleet.status(first).request.estimate_seconds;
    assert!(
        matches!(estimate, Some(180..=190)),
        "the p90 of 10 to 200 s is about 180 s, got {estimate:?}"
    );
    runs(&fleet, "slow", 40, 1000, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    assert_eq!(fleet.status(first).request.estimate_seconds, estimate);
    let later = fleet.send(hist("later"));
    assert_ne!(fleet.status(later).request.estimate_seconds, estimate);
}

#[tokio::test]
async fn nineteen_finished_runs_give_no_history_estimate_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "r", 19, 60, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    let next = fleet.send(hist("after"));
    assert_eq!(fleet.status(next).request.estimate_seconds, None);
    assert_eq!(expected_run_ms(&fleet, next), None);
}

#[tokio::test]
async fn a_class_of_twenty_crashes_and_five_good_runs_gets_no_history_estimate_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "crash", 20, 3, 1).await;
    runs(&fleet, "good", 5, 60, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    let next = fleet.send(hist("after"));
    assert_eq!(fleet.status(next).request.estimate_seconds, None);
    assert_eq!(expected_run_ms(&fleet, next), None);
}

#[tokio::test]
async fn a_run_that_hit_its_timeout_counts_at_the_length_it_ran_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "good", 19, 60, 0).await;
    let mut slow = hist("slow");
    slow["execution_timeout_seconds"] = 100.into();
    let id = fleet.send(slow);
    fleet.tick().await;
    fleet.advance_seconds(101);
    fleet.tick().await;
    assert_eq!(fleet.state(id), PassengerState::TimedOut);
    fleet.coordinator.refresh_run_times().unwrap();
    let next = fleet.send(hist("after"));
    let mean = expected_run_ms(&fleet, next).expect("20 samples make a class mean");
    assert!(
        (61_000..=64_000).contains(&mean),
        "19 runs of 60 s and one of about 100 s average about 62 s, got {mean} ms"
    );
}

#[tokio::test]
async fn expected_run_ms_is_the_mean_not_the_p50_and_is_frozen_at_submit_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "fast", 19, 10, 0).await;
    run_for(&fleet, hist("slow"), 210, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    let next = fleet.send(hist("after"));
    let frozen = expected_run_ms(&fleet, next).expect("20 samples");
    assert!(
        (19_000..=21_000).contains(&frozen),
        "mean 20 s, p50 10 s, got {frozen} ms"
    );
    runs(&fleet, "slower", 60, 500, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    assert_eq!(expected_run_ms(&fleet, next), Some(frozen));
}

#[tokio::test]
async fn the_expected_start_of_a_pin_follows_the_holders_estimate_and_the_guaranteed_start_stays_981(
) {
    let fleet = fleet(&[("mars", Arch::Amd64, 16)], "").await;
    let mut holder = request("holder", Arch::Amd64, 12, 7200);
    holder["estimate_seconds"] = 600.into();
    fleet.send(holder);
    fleet.tick().await;
    let big = fleet.send(request("big", Arch::Amd64, 8, 600));
    fleet.tick().await;
    let started = fleet.clock.now_ms() as i64;
    let set = fleet.pinned(big);
    assert_eq!(set.len(), 1);
    let guaranteed = set[0]["start_at_ms"].as_i64().unwrap();
    assert!(guaranteed >= started + 7_200_000, "S follows the hard end");
    let before = fleet.coordinator.pin_expected_starts();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].0, big);
    assert!(
        (started + 599_000..=started + 601_000).contains(&before[0].2),
        "expected start is the holder's start plus its 600 s estimate"
    );
    fleet.advance_seconds(900);
    fleet.tick().await;
    let after = fleet.coordinator.pin_expected_starts();
    assert!(
        after[0].2 >= fleet.clock.now_ms() as i64,
        "a holder past its estimate moves the expected start to now or later"
    );
    assert!(after[0].2 > before[0].2);
    assert!(fleet.audited("pin_slip").is_empty(), "S did not move");
}

#[tokio::test]
async fn a_queued_passenger_behind_a_class_with_nineteen_samples_shows_no_wait_estimate_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "r", 19, 100, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    let mut holder = hist("holder");
    holder["resources"]["nano_cpus"] = 16_000_000_000u64.into();
    fleet.send(holder);
    fleet.tick().await;
    let waiting = fleet.send(request("waiting", Arch::Amd64, 4, 600));
    fleet.tick().await;
    let waits = fleet.coordinator.wait_estimates().await.unwrap();
    let mine = waits.iter().find(|(id, _)| *id == waiting).expect("listed");
    assert_eq!(mine.1, None, "unknown, the holder's class has 19 samples");
}

#[tokio::test]
async fn a_queued_passenger_behind_a_known_class_shows_about_the_class_p50_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "r", 20, 100, 0).await;
    fleet.coordinator.refresh_run_times().unwrap();
    let mut holder = hist("holder");
    holder["resources"]["nano_cpus"] = 16_000_000_000u64.into();
    fleet.send(holder);
    fleet.tick().await;
    let waiting = fleet.send(request("waiting", Arch::Amd64, 4, 600));
    fleet.tick().await;
    let waits = fleet.coordinator.wait_estimates().await.unwrap();
    let mine = waits.iter().find(|(id, _)| *id == waiting).expect("listed");
    assert!(
        matches!(mine.1, Some(90..=110)),
        "about 100 s, got {:?}",
        mine.1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refresh_runs_while_dispatch_places_a_passenger_981() {
    let fleet = std::sync::Arc::new(history_fleet("").await);
    runs(&fleet, "r", 20, 30, 0).await;
    let refreshing = {
        let coordinator = fleet.coordinator.clone();
        tokio::task::spawn_blocking(move || {
            (0..50)
                .map(|_| coordinator.refresh_run_times().unwrap())
                .sum::<usize>()
        })
    };
    let mut placed = Vec::new();
    for n in 0..10 {
        placed.push(fleet.send(hist(&format!("during-{n}"))));
        fleet.tick().await;
    }
    let rows = refreshing.await.unwrap();
    assert!(
        rows >= 20 * 50,
        "each refresh read the 20 finished runs, read {rows}"
    );
    for id in placed {
        assert_eq!(fleet.state(id), PassengerState::Running);
    }
}

#[tokio::test]
async fn depot_tune_prints_the_estimate_recommendation_and_the_overrun_share_981() {
    let fleet = history_fleet("").await;
    for n in 0..20 {
        let mut wanted = hist(&format!("t{n}"));
        wanted["estimate_seconds"] = 60.into();
        run_for(&fleet, wanted, if n < 15 { 30 } else { 90 }, 0).await;
    }
    let text = profile_text(&journal(&fleet), &fleet.config, fleet.clock.now_ms()).unwrap();
    let who = operator().name;
    assert!(text.contains("profile hist: 20 runs"), "{text}");
    assert!(text.contains("recommended estimate 90 s"), "{text}");
    assert!(
        text.contains(&format!("profile hist, {who}: 20 with an estimate")),
        "{text}"
    );
    assert!(text.contains("5 of 20 (25%) ran past"), "{text}");
    assert!(
        text.contains("execution timeout 600 s, p99 run time 90 s"),
        "{text}"
    );
}

#[tokio::test]
async fn depot_tune_recommends_no_estimate_under_twenty_runs_981() {
    let fleet = history_fleet("").await;
    runs(&fleet, "r", 19, 30, 0).await;
    let text = profile_text(&journal(&fleet), &fleet.config, fleet.clock.now_ms()).unwrap();
    assert!(text.contains("profile hist: 19 runs"), "{text}");
    assert!(
        text.contains("no estimate recommended yet (needs 20)"),
        "{text}"
    );
}
