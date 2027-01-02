use std::path::Path;
use std::sync::Arc;

use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::stats::{Advice, Evidence};
use busfactory_depot_core::ResourceRequest;
use rusqlite::Connection;

const GIB: u64 = 1 << 30;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
const BASE: u64 = 1_800_000_000_000;

#[derive(Clone, Copy)]
struct Kind {
    profile: &'static str,
    memory_gib: u64,
    peak_gib: Option<u64>,
}

const PLAIN: Kind = Kind {
    profile: "plain",
    memory_gib: 1,
    peak_gib: None,
};

struct Journal {
    db: Connection,
    next: u32,
}

impl Journal {
    fn add(
        &mut self,
        created: u64,
        started: Option<u64>,
        finished: u64,
        kind: Kind,
        group: Option<&str>,
    ) {
        self.next += 1;
        let id = format!("p{}", self.next);
        let request = serde_json::json!({
            "profile": kind.profile,
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": kind.memory_gib * GIB},
        })
        .to_string();
        let report = kind
            .peak_gib
            .map(|peak| serde_json::json!({"peak_anon_bytes": peak * GIB}).to_string());
        self.db
            .execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms, submit_group) VALUES (?1, 'ci', ?1, ?2, ?1, ?3, ?4)",
                rusqlite::params![id, request, created as i64, group],
            )
            .unwrap();
        self.db
            .execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms, report) VALUES (?1, ?1, 1, 'succeeded', ?2, ?3, ?4, ?3, ?5)",
                rusqlite::params![id, created as i64, finished as i64, started.map(|s| s as i64), report],
            )
            .unwrap();
    }

    fn period(&mut self, start: u64, minutes: u64, seats: u64, kind: Kind, groups: u64) {
        for slot in 0..seats {
            let group = (groups > 0).then(|| format!("agent-{}", slot % groups));
            let mut at = 0;
            while at < minutes {
                let run = (minutes - at).min(10);
                let from = start + at * MINUTE;
                self.add(
                    from,
                    Some(from),
                    start + (at + run) * MINUTE,
                    kind,
                    group.as_deref(),
                );
                at += run;
            }
        }
        let end = start + minutes * MINUTE;
        self.add(start, Some(end), end + 5 * MINUTE, kind, None);
    }

    fn quick(&mut self, at: u64, kind: Kind) {
        self.add(at, Some(at), at + 5 * MINUTE, kind, None);
    }
}

fn open(dir: &Path, at: u64, cpus: u64) -> (Arc<Coordinator>, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::at(at));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: 64 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.fleet.name = "home".into();
    config.server.state_dir = dir.join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    (
        Coordinator::open(config, None, backend, clock.clone()).unwrap(),
        clock,
    )
}

async fn advice_of(cpus: u64, fill: impl FnOnce(&mut Journal)) -> (Advice, Advice) {
    advice_after(cpus, 0, fill).await
}

async fn advice_after(cpus: u64, ticks: u64, fill: impl FnOnce(&mut Journal)) -> (Advice, Advice) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    let path = dir.path().join("state/journal.sqlite");
    Connection::open(&path)
        .unwrap()
        .execute_batch(include_str!("data/journal_100.sql"))
        .unwrap();
    drop(open(dir.path(), BASE, cpus));
    let mut journal = Journal {
        db: Connection::open(&path).unwrap(),
        next: 0,
    };
    journal.db.execute_batch("BEGIN").unwrap();
    fill(&mut journal);
    journal.db.execute_batch("COMMIT").unwrap();
    drop(journal);
    let (coordinator, clock) = open(dir.path(), BASE + 7 * DAY, cpus);
    coordinator.buses().await;
    coordinator.sample().unwrap();
    for _ in 0..ticks {
        clock.advance(MINUTE);
        coordinator.sample().unwrap();
    }
    let load = coordinator.queue().await.unwrap().load.unwrap();
    let own = load.queues["default"].advice.clone();
    (load.advice, own)
}

#[tokio::test]
async fn a_week_that_ran_eight_or_nine_at_once_whenever_something_waited_gives_eight_to_nine_989() {
    let (advice, queue) = advice_of(8, |j| {
        for day in 0..7 {
            let seats = if day < 4 { 8 } else { 9 };
            j.period(BASE + day * DAY + 2 * HOUR, 100, seats, PLAIN, 0);
        }
    })
    .await;
    assert_eq!(advice.evidence, Evidence::Measured, "{advice:?}");
    assert_eq!((advice.busy_minutes, advice.busy_periods), (700, 7));
    let seats = advice.seats.unwrap();
    assert_eq!((seats.p50, seats.p95), (8, 9));
    assert_eq!(advice.nominal_seats, Some(8));
    assert!(!advice.apart);
    assert_eq!(queue.seats, advice.seats);
    assert_eq!(queue.busy_minutes, 700);
}

#[tokio::test]
async fn one_hundred_and_nineteen_busy_minutes_give_no_number_989() {
    let (advice, _) = advice_of(8, |j| {
        for (day, minutes) in [40, 40, 39].into_iter().enumerate() {
            j.period(BASE + day as u64 * DAY + 2 * HOUR, minutes, 8, PLAIN, 0);
        }
    })
    .await;
    assert_eq!(advice.evidence, Evidence::NotEnoughData, "{advice:?}");
    assert_eq!((advice.busy_minutes, advice.busy_periods), (119, 3));
    assert_eq!(advice.seats, None);
    assert_eq!(advice.nominal_seats, Some(8));
}

#[tokio::test]
async fn two_hundred_busy_minutes_in_one_unbroken_stretch_give_no_number_989() {
    let (advice, _) = advice_of(8, |j| j.period(BASE + DAY + 2 * HOUR, 200, 8, PLAIN, 0)).await;
    assert_eq!(advice.evidence, Evidence::NotEnoughData, "{advice:?}");
    assert_eq!((advice.busy_minutes, advice.busy_periods), (200, 2));
    assert_eq!(advice.seats, None);
}

#[tokio::test]
async fn a_fleet_that_stays_saturated_for_ten_hours_still_gets_a_number_989() {
    let (advice, _) = advice_of(8, |j| j.period(BASE + DAY + 2 * HOUR, 600, 8, PLAIN, 0)).await;
    assert_eq!(advice.evidence, Evidence::Measured, "{advice:?}");
    assert_eq!((advice.busy_minutes, advice.busy_periods), (600, 5));
    assert_eq!(advice.seats.unwrap().p50, 8);
}

#[tokio::test]
async fn the_advice_after_a_restart_equals_the_advice_a_tick_and_an_hour_later_989() {
    let fill = |j: &mut Journal| {
        for day in 0..4 {
            j.period(BASE + day * DAY + 2 * HOUR, 100, 8, PLAIN, 3);
        }
    };
    let (first, first_queue) = advice_after(8, 0, fill).await;
    assert_eq!(first.evidence, Evidence::Measured, "{first:?}");
    assert_eq!(first.nominal_seats, Some(8));
    assert_eq!((first.groups, first.agents), (3, Some(3)));
    for ticks in [1, 61] {
        let (later, later_queue) = advice_after(8, ticks, fill).await;
        assert_eq!(later, first, "{ticks} ticks");
        assert_eq!(later_queue, first_queue, "{ticks} ticks");
    }
}

#[tokio::test]
async fn an_unknown_evidence_word_from_a_newer_coordinator_reads_as_unknown_989() {
    let advice: Advice = serde_json::from_value(serde_json::json!({
        "evidence": "a_word_from_a_later_build",
        "busy_minutes": 0,
        "busy_periods": 0,
        "apart": false,
        "groups": 0,
    }))
    .unwrap();
    assert_eq!(advice.evidence, Evidence::Unknown);
}

#[tokio::test]
async fn a_week_with_no_queue_says_so_and_gives_the_nominal_seats_989() {
    let (advice, _) = advice_of(8, |j| {
        for hour in 0..100 {
            j.quick(BASE + hour * HOUR, PLAIN);
        }
    })
    .await;
    assert_eq!(advice.evidence, Evidence::NoQueue, "{advice:?}");
    assert_eq!(advice.busy_minutes, 0);
    assert_eq!(advice.seats, None);
    assert_eq!(advice.nominal_seats, Some(8));
}

#[tokio::test]
async fn busy_hours_that_switch_between_a_heavy_profile_and_a_light_one_keep_both_in_the_mix_989() {
    let heavy = Kind {
        profile: "heavy",
        memory_gib: 8,
        peak_gib: None,
    };
    let light = Kind {
        profile: "light",
        memory_gib: 1,
        peak_gib: None,
    };
    let (advice, queue) = advice_of(16, |j| {
        for day in 0..7 {
            let (kind, seats) = if day % 2 == 0 {
                (heavy, 4)
            } else {
                (light, 12)
            };
            j.period(BASE + day * DAY + 2 * HOUR, 100, seats, kind, 0);
        }
    })
    .await;
    assert_eq!(advice.evidence, Evidence::Measured, "{advice:?}");
    let seats = advice.seats.unwrap();
    assert_eq!((seats.p50, seats.p95), (4, 12), "{advice:?}");
    assert_eq!(
        advice.mix.keys().cloned().collect::<Vec<_>>(),
        ["heavy", "light"]
    );
    assert!(advice.mix["heavy"].runs > 0 && advice.mix["light"].runs > 0);
    assert_eq!(advice.mix["heavy"].reserved_memory_bytes, 8 * GIB);
    assert_eq!(advice.mix["light"].reserved_memory_bytes, GIB);
    assert_eq!(queue.mix, advice.mix);
    let bands: Vec<(u32, u32)> = advice
        .busy_bands
        .iter()
        .map(|b| (b.running, b.hours))
        .collect();
    assert_eq!(bands, [(4, 8), (12, 6)]);
}

#[tokio::test]
async fn measured_and_arithmetic_seats_more_than_one_and_a_half_times_apart_say_so_989() {
    let (advice, _) = advice_of(8, |j| {
        for day in 0..4 {
            j.period(BASE + day * DAY + 2 * HOUR, 100, 13, PLAIN, 0);
        }
    })
    .await;
    assert_eq!(advice.seats.unwrap().p50, 13, "{advice:?}");
    assert_eq!(advice.nominal_seats, Some(8));
    assert!(advice.apart);
}

#[tokio::test]
async fn the_agents_sentence_needs_three_groups_seen_in_busy_time_989() {
    let fill = |groups: u64| {
        move |j: &mut Journal| {
            for day in 0..4 {
                j.period(BASE + day * DAY + 2 * HOUR, 100, 8, PLAIN, groups);
            }
        }
    };
    let (three, _) = advice_of(8, fill(3)).await;
    assert_eq!((three.groups, three.agents), (3, Some(3)), "{three:?}");
    let (two, _) = advice_of(8, fill(2)).await;
    assert_eq!((two.groups, two.agents), (2, None), "{two:?}");
    let (none, _) = advice_of(8, fill(0)).await;
    assert_eq!((none.groups, none.agents), (0, None), "{none:?}");
}

#[tokio::test]
async fn a_band_of_busy_hours_under_six_prints_its_count_and_no_percentiles_989() {
    let (advice, _) = advice_of(9, |j| {
        for day in 0..7 {
            let seats = if day < 6 { 8 } else { 9 };
            j.period(BASE + day * DAY + 2 * HOUR, 60, seats, PLAIN, 0);
        }
    })
    .await;
    let band = |running: u32| {
        advice
            .busy_bands
            .iter()
            .find(|b| b.running == running)
            .unwrap()
    };
    assert_eq!(band(8).hours, 6);
    assert_eq!(band(8).wait_ms.p50, Some(0));
    assert_eq!(band(9).hours, 1);
    assert!(band(9).wait_ms.count > 0);
    assert_eq!((band(9).wait_ms.p50, band(9).wait_ms.p95), (None, None));
}

#[tokio::test]
async fn ten_gib_reserved_and_four_gib_peak_print_both_seats_and_name_memory_as_the_limit_989() {
    let big = Kind {
        profile: "big",
        memory_gib: 10,
        peak_gib: Some(4),
    };
    let rare = Kind {
        profile: "rare",
        memory_gib: 10,
        peak_gib: Some(4),
    };
    let (advice, _) = advice_of(10, |j| {
        for day in 0..4 {
            j.period(BASE + day * DAY + 2 * HOUR, 100, 6, big, 0);
        }
        for hour in 0..19 {
            j.quick(BASE + (20 + hour) * HOUR, rare);
        }
    })
    .await;
    assert_eq!(advice.nominal_seats, Some(6), "{advice:?}");
    assert_eq!(advice.binds["w1"], "memory");
    assert_eq!(advice.seats_by_peak, Some(10), "{advice:?}");
    assert_eq!(advice.binds_by_peak["w1"], "cpu");
    assert_eq!(advice.mix["big"].p95_peak_bytes, Some(4 * GIB));
    assert_eq!(advice.mix["rare"].runs, 19);
    assert_eq!(advice.mix["rare"].p95_peak_bytes, None);
}

#[tokio::test]
async fn a_mix_with_no_class_of_twenty_runs_prints_no_peak_figure_989() {
    let few = Kind {
        profile: "few",
        memory_gib: 10,
        peak_gib: Some(4),
    };
    let (advice, _) = advice_of(10, |j| {
        j.period(BASE + 2 * HOUR, 20, 2, few, 0);
    })
    .await;
    assert!(advice.nominal_seats.is_some(), "{advice:?}");
    assert_eq!(advice.mix["few"].p95_peak_bytes, None, "{advice:?}");
    assert_eq!(advice.seats_by_peak, None, "{advice:?}");
    assert!(advice.binds_by_peak.is_empty(), "{advice:?}");
    let text = advice.render();
    assert!(!text.contains("by what the passengers used"), "{text}");
}
