use busfactory_depot_core::seat_reservations::{summarize, SeatReservationSample};
use busfactory_depot_core::stats::{
    downsample, fold, percentile, rate, service_rate, spread, Bucket, Gate, Level, Load, Rate,
    Source, Spread, State, TripEnd, TripRow,
};
use busfactory_depot_core::{journal_disk, tuning};
use serde_json::Value;

const MINUTE: u64 = 60_000;
const THRESHOLD: u64 = 3_600_000;

fn old_integer_rank(len: usize, percent: usize) -> usize {
    (len * percent).div_ceil(100).max(1) - 1
}

fn old_float_rank(len: usize, q: f64) -> usize {
    ((q * len as f64).ceil() as usize).clamp(1, len) - 1
}

#[test]
fn the_p95_of_one_to_twenty_is_nineteen_991() {
    let values: Vec<u64> = (1..=20).collect();
    assert_eq!(percentile(&values, 95), 19);
    assert_eq!(percentile(&values, 50), 10);
    assert_eq!(percentile(&[7u64], 95), 7);
    let floats: Vec<f64> = (1..=20).map(f64::from).collect();
    assert_eq!(percentile(&floats, 95), 19.0);
}

#[test]
fn the_rank_rule_gives_what_every_old_copy_gave_991() {
    for len in 1..=2000usize {
        for percent in [50usize, 95, 99] {
            let rank = old_integer_rank(len, percent);
            let values: Vec<usize> = (0..len).collect();
            assert_eq!(percentile(&values, percent), rank, "{len} {percent}");
            assert_eq!(
                rank,
                old_float_rank(len, percent as f64 / 100.0),
                "{len} {percent}"
            );
        }
    }
}

#[test]
fn the_tuning_spread_gives_the_values_it_gave_before_991() {
    let samples: Vec<f64> = (1..=20).rev().map(f64::from).collect();
    let got = tuning::spread(&samples).unwrap();
    assert_eq!((got.p50, got.p95, got.max), (10.0, 19.0, 20.0));
    let odd = tuning::spread(&[9.0, 1.0, 5.0, 3.0, 7.0, 11.0, 13.0]).unwrap();
    assert_eq!((odd.p50, odd.p95, odd.max), (7.0, 13.0, 13.0));
    assert_eq!(
        tuning::spread(&[4.0]).map(|s| (s.p50, s.p95)),
        Some((4.0, 4.0))
    );
    assert_eq!(tuning::spread(&[]), None);
}

#[test]
fn the_seat_reservation_distribution_gives_the_values_it_gave_before_991() {
    let samples: Vec<SeatReservationSample> = (1..=20u64)
        .rev()
        .map(|n| SeatReservationSample {
            key: "k".into(),
            profile: None,
            image: "img".into(),
            command: "cmd".into(),
            limit_memory_bytes: 1 << 40,
            reserved_memory_bytes: 1 << 30,
            peak_anon_bytes: Some(n * 1000),
            cpu_millicores: Some(n),
        })
        .collect();
    let class = &summarize(&samples)[0];
    let anon = class.peak_anon_bytes.unwrap();
    assert_eq!((anon.p50, anon.p95, anon.max), (10_000, 19_000, 20_000));
    let cpu = class.cpu_millicores.unwrap();
    assert_eq!((cpu.p50, cpu.p95, cpu.max), (10, 19, 20));
}

#[test]
fn the_fsync_stats_give_the_values_they_gave_before_991() {
    let samples: Vec<f64> = (1..=100).rev().map(f64::from).collect();
    let got = journal_disk::fsync_stats(&samples).unwrap();
    assert_eq!((got.p50_ms, got.p99_ms), (50.0, 99.0));
    let few = journal_disk::fsync_stats(&[3.0, 1.0, 2.0]).unwrap();
    assert_eq!((few.p50_ms, few.p99_ms), (2.0, 3.0));
}

#[test]
fn under_the_floors_a_spread_keeps_its_count_and_drops_the_value_991() {
    let waits = |n: u64| -> Vec<u64> { (1..=n).map(|v| v * 1000).collect() };
    assert_eq!(
        spread(&waits(4)),
        Spread {
            count: 4,
            p50: None,
            p95: None
        }
    );
    assert_eq!(
        spread(&waits(5)),
        Spread {
            count: 5,
            p50: Some(3000),
            p95: None
        }
    );
    assert_eq!(
        spread(&waits(19)),
        Spread {
            count: 19,
            p50: Some(10_000),
            p95: None
        }
    );
    assert_eq!(
        spread(&waits(20)),
        Spread {
            count: 20,
            p50: Some(10_000),
            p95: Some(19_000)
        }
    );
    assert_eq!(
        spread(&[]),
        Spread {
            count: 0,
            p50: None,
            p95: None
        }
    );
}

fn trip(
    passenger: &str,
    created: u64,
    started: Option<u64>,
    ended: Option<u64>,
    end: Option<TripEnd>,
) -> TripRow {
    TripRow {
        passenger: passenger.into(),
        created_ms: created,
        started_ms: started,
        ended_ms: ended,
        end,
        by_rule: false,
    }
}

fn totals(buckets: &[Bucket]) -> Bucket {
    downsample(buckets)
}

#[test]
fn a_passenger_with_three_trips_is_one_accepted_and_one_finished_991() {
    let rows = vec![
        trip("a", 0, Some(1_000), Some(5_000), Some(TripEnd::Retried)),
        trip("a", 5_000, Some(6_000), Some(9_000), Some(TripEnd::Retried)),
        trip(
            "a",
            9_000,
            Some(10_000),
            Some(20_000),
            Some(TripEnd::Succeeded),
        ),
    ];
    let all = totals(&fold(&rows, 0, MINUTE, 1));
    assert_eq!(
        (
            all.accepted,
            all.started,
            all.finished,
            all.succeeded,
            all.requeued
        ),
        (1, 1, 1, 1, 2)
    );
    assert_eq!((all.ended_early, all.left_unserved), (0, 0));
    assert_eq!(all.in_system.last, 0);
}

#[test]
fn a_failed_exit_is_finished_but_not_succeeded_991() {
    let rows = vec![trip(
        "a",
        0,
        Some(1_000),
        Some(5_000),
        Some(TripEnd::Failed),
    )];
    let all = totals(&fold(&rows, 0, MINUTE, 1));
    assert_eq!((all.finished, all.succeeded), (1, 0));
}

#[test]
fn reclaims_and_pin_stops_are_requeued_never_a_second_arrival_or_a_finish_991() {
    let rows = vec![
        trip("a", 0, Some(1_000), Some(5_000), Some(TripEnd::Reclaimed)),
        trip(
            "a",
            5_000,
            Some(6_000),
            Some(9_000),
            Some(TripEnd::PinStopped),
        ),
        trip("a", 9_000, None, None, None),
    ];
    let all = totals(&fold(&rows, 0, MINUTE, 1));
    assert_eq!(
        (
            all.accepted,
            all.finished,
            all.requeued,
            all.ended_early,
            all.left_unserved
        ),
        (1, 0, 2, 0, 0)
    );
    assert_eq!(all.in_system.last, 1);
}

#[test]
fn timed_out_lost_and_cancelled_after_start_are_ended_early_991() {
    let rows = vec![
        trip("a", 0, Some(1_000), Some(5_000), Some(TripEnd::TimedOut)),
        trip("b", 0, Some(1_000), Some(5_000), Some(TripEnd::Lost)),
        trip("c", 0, Some(1_000), Some(5_000), Some(TripEnd::Cancelled)),
    ];
    let all = totals(&fold(&rows, 0, MINUTE, 1));
    assert_eq!(
        (
            all.accepted,
            all.finished,
            all.ended_early,
            all.left_unserved
        ),
        (3, 0, 3, 0)
    );
}

#[test]
fn expired_and_cancelled_before_start_are_left_unserved_991() {
    let rows = vec![
        trip("a", 0, None, Some(5_000), Some(TripEnd::Expired)),
        trip("b", 0, None, Some(5_000), Some(TripEnd::Cancelled)),
    ];
    let all = totals(&fold(&rows, 0, MINUTE, 1));
    assert_eq!(
        (
            all.accepted,
            all.started,
            all.finished,
            all.ended_early,
            all.left_unserved
        ),
        (2, 0, 0, 0, 2)
    );
}

#[test]
fn the_levels_split_queued_into_room_and_rule_991() {
    let mut held = trip("h", 0, None, None, None);
    held.by_rule = true;
    let rows = vec![
        held,
        trip("q", 0, None, None, None),
        trip("r", 0, Some(1_000), None, None),
    ];
    let bucket = &fold(&rows, 0, MINUTE, 1)[0];
    assert_eq!(bucket.in_system.last, 3);
    assert_eq!(bucket.queued.last, 2);
    assert_eq!(bucket.running.last, 1);
    assert_eq!(bucket.waiting_for_room.last, 1);
    assert_eq!(bucket.waiting_by_rule.last, 1);
}

fn seeded_history(mut seed: u64) -> Vec<TripRow> {
    let mut next = move |bound: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };
    let mut rows = Vec::new();
    for id in 0..400 {
        let name = format!("p{id}");
        let mut created = next(23 * 60) * MINUTE;
        for attempt in 0..3 {
            let wait = next(90) * MINUTE;
            let run = (1 + next(40)) * MINUTE;
            let started = created + wait;
            let (started, ended, end) = match next(10) {
                0 => (None, created + wait, TripEnd::Expired),
                1 => (None, created + wait, TripEnd::Cancelled),
                2 if attempt < 2 => (Some(started), started + run, TripEnd::Retried),
                3 if attempt < 2 => (Some(started), started + run, TripEnd::Reclaimed),
                4 => (Some(started), started + run, TripEnd::TimedOut),
                5 => (Some(started), started + run, TripEnd::Lost),
                6 => (Some(started), started + run, TripEnd::Failed),
                7 => (Some(started), started + run, TripEnd::Cancelled),
                _ => (Some(started), started + run, TripEnd::Succeeded),
            };
            let requeue = matches!(end, TripEnd::Retried | TripEnd::Reclaimed);
            rows.push(trip(&name, created, started, Some(ended), Some(end)));
            if !requeue {
                break;
            }
            created = ended;
        }
    }
    rows
}

#[test]
fn what_is_in_the_system_is_what_came_in_minus_what_left_in_every_bucket_991() {
    for seed in [1u64, 7, 99] {
        let rows = seeded_history(seed);
        let buckets = fold(&rows, 0, MINUTE, 36 * 60);
        let mut previous = 0u32;
        for (at, bucket) in buckets.iter().enumerate() {
            let left = bucket.finished + bucket.ended_early + bucket.left_unserved;
            assert_eq!(
                bucket.in_system.last,
                previous + bucket.accepted - left,
                "seed {seed} bucket {at}"
            );
            assert_eq!(
                bucket.queued.last + bucket.running.last,
                bucket.in_system.last,
                "seed {seed} bucket {at}"
            );
            assert_eq!(bucket.at_ms, at as u64 * MINUTE);
            previous = bucket.in_system.last;
        }
        assert_eq!(previous, 0, "seed {seed}");
        let all = totals(&buckets);
        assert_eq!(all.accepted, 400);
        assert_eq!(
            all.accepted,
            all.finished + all.ended_early + all.left_unserved
        );
    }
}

#[test]
fn the_same_history_in_bigger_buckets_adds_up_to_the_same_counts_991() {
    let rows = seeded_history(5);
    let minutes = totals(&fold(&rows, 0, MINUTE, 36 * 60));
    let hours = totals(&fold(&rows, 0, 60 * MINUTE, 36));
    assert_eq!(
        (
            minutes.accepted,
            minutes.finished,
            minutes.requeued,
            minutes.succeeded
        ),
        (
            hours.accepted,
            hours.finished,
            hours.requeued,
            hours.succeeded
        )
    );
}

fn at_minutes(minutes_ago: &[u64], now: u64) -> Vec<u64> {
    minutes_ago.iter().map(|m| now - m * MINUTE).collect()
}

#[test]
fn a_rate_needs_twenty_events_and_widens_its_window_to_get_them_991() {
    let now = 100 * MINUTE;
    let mut recent = vec![1u64; 12];
    let fifteen = rate(&at_minutes(&recent, now), now);
    assert_eq!(
        (fifteen.events, fifteen.window_ms, fifteen.per_hour),
        (12, 60 * MINUTE, None)
    );

    recent.extend(vec![20u64; 8]);
    let thirty = rate(&at_minutes(&recent, now), now);
    assert_eq!((thirty.events, thirty.window_ms), (20, 30 * MINUTE));
    assert_eq!(thirty.per_hour, Some(40.0));

    let mut sparse = vec![1u64; 12];
    sparse.extend(vec![20u64; 3]);
    sparse.extend(vec![45u64; 5]);
    let sixty = rate(&at_minutes(&sparse, now), now);
    assert_eq!((sixty.events, sixty.window_ms), (20, 60 * MINUTE));
    assert_eq!(sixty.per_hour, Some(20.0));

    let quick = rate(&at_minutes(&[2u64; 20], now), now);
    assert_eq!((quick.events, quick.window_ms), (20, 15 * MINUTE));
    assert_eq!(quick.per_hour, Some(80.0));
}

#[test]
fn five_events_in_the_hour_give_the_count_and_no_rate_991() {
    let now = 100 * MINUTE;
    let got = rate(&at_minutes(&[3, 10, 20, 40, 59], now), now);
    assert_eq!(
        got,
        Rate {
            events: 5,
            window_ms: 60 * MINUTE,
            per_hour: None
        }
    );
    let none = rate(&[], now);
    assert_eq!(
        none,
        Rate {
            events: 0,
            window_ms: 60 * MINUTE,
            per_hour: None
        }
    );
}

fn minute_bucket(at: u64, accepted: u32, queued: (u32, u32)) -> Bucket {
    Bucket {
        at_ms: at * MINUTE,
        accepted,
        finished: 1,
        succeeded: 1,
        requeued: 2,
        in_system: Level {
            last: queued.1 + 1,
            max: queued.0 + 1,
        },
        queued: Level {
            last: queued.1,
            max: queued.0,
        },
        ..Bucket::default()
    }
}

#[test]
fn five_minute_buckets_fold_into_one_with_counts_added_and_levels_kept_991() {
    let five = [
        minute_bucket(0, 1, (3, 2)),
        minute_bucket(1, 2, (9, 4)),
        minute_bucket(2, 0, (5, 5)),
        minute_bucket(3, 4, (6, 1)),
        minute_bucket(4, 3, (4, 3)),
    ];
    let one = downsample(&five);
    assert_eq!(one.at_ms, 0);
    assert_eq!(
        (one.accepted, one.finished, one.succeeded, one.requeued),
        (10, 5, 5, 10)
    );
    assert_eq!(one.queued, Level { last: 3, max: 9 });
    assert_eq!(one.in_system, Level { last: 4, max: 10 });
}

#[test]
fn the_service_rate_is_measured_from_ten_finishes_else_nominal_991() {
    assert_eq!(
        service_rate(10, 30 * MINUTE, 99.0),
        (20.0, Source::Measured)
    );
    assert_eq!(service_rate(9, 30 * MINUTE, 99.0), (99.0, Source::Nominal));
    assert_eq!(service_rate(50, 0, 12.0), (12.0, Source::Nominal));
}

fn run_gate(gate: &mut Gate, from: u64, minutes: u64, clear: u64) -> Vec<State> {
    (from..from + minutes)
        .map(|m| gate.step(m * MINUTE, Some(clear), 5, 0, 0, THRESHOLD))
        .collect()
}

#[test]
fn a_steady_load_under_capacity_never_leaves_ok_991() {
    let mut gate = Gate::default();
    let states = run_gate(&mut gate, 0, 600, THRESHOLD / 5);
    assert!(states.iter().all(|s| *s == State::Ok));
}

#[test]
fn a_busy_fleet_is_busy_above_a_quarter_of_the_threshold_991() {
    let mut gate = Gate::default();
    let states = run_gate(&mut gate, 0, 60, THRESHOLD / 2);
    assert!(states.iter().all(|s| *s == State::Busy));
}

#[test]
fn a_backlog_over_the_threshold_turns_overloaded_after_fifteen_minutes_not_fourteen_991() {
    let mut fourteen = Gate::default();
    let states = run_gate(&mut fourteen, 0, 15, THRESHOLD * 2);
    assert!(states.iter().all(|s| *s != State::Overloaded), "{states:?}");

    let mut fifteen = Gate::default();
    let states = run_gate(&mut fifteen, 0, 16, THRESHOLD * 2);
    assert_eq!(states[14], State::Busy);
    assert_eq!(states[15], State::Overloaded);
}

#[test]
fn overloaded_clears_after_fifteen_minutes_under_half_the_threshold_991() {
    let mut gate = Gate::default();
    run_gate(&mut gate, 0, 20, THRESHOLD * 2);
    assert_eq!(
        gate.step(20 * MINUTE, Some(THRESHOLD * 2), 5, 0, 0, THRESHOLD),
        State::Overloaded
    );
    let states = run_gate(&mut gate, 21, 16, THRESHOLD * 2 / 5);
    assert!(
        states[..15].iter().all(|s| *s == State::Overloaded),
        "{states:?}"
    );
    assert_ne!(states[15], State::Overloaded);
}

#[test]
fn between_half_and_the_threshold_overloaded_stays_991() {
    let mut gate = Gate::default();
    run_gate(&mut gate, 0, 20, THRESHOLD * 2);
    let states = run_gate(&mut gate, 20, 120, THRESHOLD * 7 / 10);
    assert!(states.iter().all(|s| *s == State::Overloaded));
}

#[test]
fn a_series_that_wobbles_around_the_threshold_does_not_flap_991() {
    let mut gate = Gate::default();
    let states: Vec<State> = (0..180u64)
        .map(|m| {
            let clear = if m % 2 == 0 {
                THRESHOLD * 12 / 10
            } else {
                THRESHOLD * 8 / 10
            };
            gate.step(m * MINUTE, Some(clear), 5, 0, 0, THRESHOLD)
        })
        .collect();
    let changes = states.windows(2).filter(|w| w[0] != w[1]).count();
    assert_eq!(changes, 0, "{states:?}");

    let mut latched = Gate::default();
    run_gate(&mut latched, 0, 20, THRESHOLD * 2);
    let states: Vec<State> = (20..200u64)
        .map(|m| {
            let clear = if m % 2 == 0 {
                THRESHOLD * 12 / 10
            } else {
                THRESHOLD * 8 / 10
            };
            latched.step(m * MINUTE, Some(clear), 5, 0, 0, THRESHOLD)
        })
        .collect();
    assert!(states.iter().all(|s| *s == State::Overloaded));
}

#[test]
fn one_expired_passenger_turns_it_overloaded_whatever_the_backlog_991() {
    let mut gate = Gate::default();
    assert_eq!(gate.step(0, Some(0), 0, 0, 1, THRESHOLD), State::Overloaded);
    let mut next = Gate::default();
    assert_eq!(next.step(0, None, 3, 0, 1, THRESHOLD), State::Overloaded);
}

#[test]
fn a_queue_behind_a_paused_bus_is_held_not_overloaded_991() {
    let mut gate = Gate::default();
    let states: Vec<State> = (0..120u64)
        .map(|m| gate.step(m * MINUTE, None, 0, 4, 0, THRESHOLD))
        .collect();
    assert!(states.iter().all(|s| *s == State::Held));
    assert_eq!(
        gate.step(121 * MINUTE, Some(0), 0, 0, 0, THRESHOLD),
        State::Ok
    );
}

fn keys(value: &Value, into: &mut Vec<String>) {
    if let Value::Object(map) = value {
        for (name, inner) in map {
            into.push(name.clone());
            keys(inner, into);
        }
    }
}

fn glossary() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/depot/NUMBERS.md"
    ))
    .expect("docs/depot/NUMBERS.md");
    text.lines()
        .filter(|line| line.starts_with('|'))
        .filter_map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let name = cells.first()?.strip_prefix('`')?.strip_suffix('`')?;
            Some((name.to_string(), cells.get(1)?.to_string()))
        })
        .collect()
}

#[test]
fn every_field_of_load_and_of_a_series_point_is_in_numbers_md_with_a_unit_991() {
    let mut fields = Vec::new();
    keys(&serde_json::to_value(Load::default()).unwrap(), &mut fields);
    keys(
        &serde_json::to_value(Bucket::default()).unwrap(),
        &mut fields,
    );
    assert!(fields.len() > 20, "{fields:?}");
    let table = glossary();
    for field in fields {
        let row = table.iter().find(|(name, _)| *name == field);
        let row = row.unwrap_or_else(|| panic!("{field} is not in docs/depot/NUMBERS.md"));
        assert!(!row.1.is_empty(), "{field} has no unit");
    }
}

#[test]
fn the_load_text_names_the_state_and_never_prints_a_number_it_does_not_have_991() {
    let load = Load {
        state: State::Overloaded,
        clear_ms: Some(4_320_000),
        accepted_per_hour: Rate {
            events: 34,
            window_ms: 30 * MINUTE,
            per_hour: Some(68.0),
        },
        finished_per_hour: Rate {
            events: 5,
            window_ms: 60 * MINUTE,
            per_hour: None,
        },
        queued: 5,
        running: 8,
        waiting_for_room: 3,
        waiting_by_rule: 2,
        queue_wait_ms: Spread {
            count: 14,
            p50: Some(180_000),
            p95: None,
        },
        ..Load::default()
    };
    let text = load.render();
    assert!(text.contains("overloaded"), "{text}");
    assert!(text.contains("clears in 1h 12m"), "{text}");
    assert!(
        text.contains("queued 5 (3 for room, 2 by rule), running 8"),
        "{text}"
    );
    assert!(text.contains("accepted 68/h over 30 min"), "{text}");
    assert!(text.contains("finished 5 in 60 min"), "{text}");
    assert!(
        text.contains("queue wait p50 3m, p95 n/a (14 samples)"),
        "{text}"
    );
    assert_eq!(text, load.render());
}

#[test]
fn held_minutes_do_not_count_toward_the_fifteen_minutes_above_991() {
    let mut gate = Gate::default();
    assert_eq!(
        gate.step(0, Some(2 * THRESHOLD), 5, 0, 0, THRESHOLD),
        State::Busy
    );
    for m in 1..14 {
        assert_eq!(gate.step(m * MINUTE, None, 0, 4, 0, THRESHOLD), State::Held);
    }
    assert_eq!(
        gate.step(14 * MINUTE, Some(2 * THRESHOLD), 5, 0, 0, THRESHOLD),
        State::Busy
    );
    assert_eq!(
        gate.step(15 * MINUTE, Some(2 * THRESHOLD), 5, 0, 0, THRESHOLD),
        State::Busy
    );
}

#[test]
fn a_failed_trip_followed_by_a_manual_retry_is_not_a_second_finish_991() {
    let rows = vec![
        trip("a", 0, Some(1_000), Some(5_000), Some(TripEnd::Failed)),
        trip(
            "a",
            6_000,
            Some(7_000),
            Some(9_000),
            Some(TripEnd::Succeeded),
        ),
    ];
    let bucket = &fold(&rows, 0, MINUTE, 1)[0];
    assert_eq!(
        (
            bucket.accepted,
            bucket.finished,
            bucket.succeeded,
            bucket.requeued
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(bucket.in_system.last, 0);
}

#[test]
fn any_trip_with_a_later_trip_is_requeued_whatever_its_end_991() {
    for end in [
        TripEnd::Cancelled,
        TripEnd::TimedOut,
        TripEnd::Lost,
        TripEnd::Expired,
    ] {
        let rows = vec![
            trip("a", 0, Some(1_000), Some(5_000), Some(end)),
            trip(
                "a",
                6_000,
                Some(7_000),
                Some(9_000),
                Some(TripEnd::Succeeded),
            ),
        ];
        let bucket = &fold(&rows, 0, MINUTE, 1)[0];
        assert_eq!(
            (
                bucket.accepted,
                bucket.finished,
                bucket.ended_early,
                bucket.left_unserved,
                bucket.requeued
            ),
            (1, 1, 0, 0, 1),
            "{end:?}"
        );
    }
}
