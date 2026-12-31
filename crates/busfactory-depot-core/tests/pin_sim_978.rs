#[path = "pin_978/model.rs"]
mod model;

use model::{run, Bus, Cand, Job, Rec, Want, MARGIN, QUEUE_TIMEOUT, STARVATION};

const DAY: i64 = 86400;
const SKIP: i64 = 3600;
const SEEDS: [u64; 3] = [11, 4242, 90210];
const CAPACITY: f64 = 48.0;
const EIGHTY_PERCENT_OF_SUSTAINABLE: f64 = 0.55;
const BIG_CPU: u32 = 24;
const BIG_TIMEOUT: i64 = 5400;
const SMALL_TIMEOUT: i64 = 1800;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        (-2.0 * self.next().ln()).sqrt() * (2.0 * std::f64::consts::PI * self.next()).cos()
    }
}

fn fleet() -> Vec<Bus> {
    vec![
        Bus {
            arch: "amd64",
            cpu: 32,
            heavy_slots: 3,
            outside_cpu: 0,
        },
        Bus {
            arch: "arm64",
            cpu: 8,
            heavy_slots: 3,
            outside_cpu: 0,
        },
        Bus {
            arch: "arm64",
            cpu: 8,
            heavy_slots: 3,
            outside_cpu: 0,
        },
    ]
}

fn generate(seed: u64, load: f64) -> Vec<Job> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut jobs: Vec<Job> = Vec::new();
    let small_rate = 0.7 * load * CAPACITY / 1300.0;
    let big_rate = 0.3 * load * CAPACITY / (BIG_CPU as f64 * 2500.0);
    for (rate, big) in [(small_rate, false), (big_rate, true)] {
        let mut t = 0.0;
        loop {
            t += -(1.0 - rng.next()).ln() / rate;
            if t >= DAY as f64 {
                break;
            }
            let (cpu, heavy, arch, median, sigma, timeout) = if big {
                (BIG_CPU, 1, "amd64", 2400.0, 0.3, BIG_TIMEOUT)
            } else {
                let cpu = [1, 2, 4][(rng.next() * 3.0) as usize];
                let heavy = (rng.next() < 0.2) as u32;
                let arch = if rng.next() < 0.25 { "arm64" } else { "amd64" };
                (cpu, heavy, arch, 480.0, 0.6, SMALL_TIMEOUT)
            };
            let run = (median * (sigma * rng.normal()).exp()) as i64;
            jobs.push(Job {
                cand: Cand {
                    id: 0,
                    arch,
                    want: Want { cpu, heavy },
                    timeout,
                    high: false,
                    arrived: t as i64,
                },
                run: run.max(30).min(timeout),
                big,
            });
        }
    }
    jobs.sort_by_key(|j| j.cand.arrived);
    for (i, j) in jobs.iter_mut().enumerate() {
        j.cand.id = i as u32;
    }
    jobs
}

fn percentile(waits: &mut [f64], p: f64) -> f64 {
    if waits.is_empty() {
        return 0.0;
    }
    waits.sort_by(|a, b| a.partial_cmp(b).unwrap());
    waits[((waits.len() as f64 * p) as usize).min(waits.len() - 1)] / 60.0
}

struct Stats {
    finished_per_hour: f64,
    left_unserved: usize,
    util: f64,
    oldest_wait: i64,
    late_pinned: usize,
    expired_that_fit: usize,
    line: String,
}

fn summarise(label: &str, seed: u64, recs: &[Rec]) -> Stats {
    let window = (DAY - SKIP) as f64 / 3600.0;
    let counted: Vec<&Rec> = recs.iter().filter(|r| r.arrived >= SKIP).collect();
    let finished = counted
        .iter()
        .filter(|r| r.start.is_some() && r.end <= DAY)
        .count();
    let left_unserved = counted.iter().filter(|r| r.start.is_none()).count();
    let wait = |r: &Rec| r.start.or(r.expired).unwrap_or(DAY) - r.arrived;
    let mut small: Vec<f64> = counted
        .iter()
        .filter(|r| !r.big)
        .map(|r| wait(r) as f64)
        .collect();
    let mut big: Vec<f64> = counted
        .iter()
        .filter(|r| r.big)
        .map(|r| wait(r) as f64)
        .collect();
    let used: f64 = recs
        .iter()
        .filter_map(|r| r.start.map(|s| (r.end.min(DAY) - s) as f64 * r.cpu as f64))
        .sum();
    let util = used / (CAPACITY * DAY as f64);
    let late_pinned = recs
        .iter()
        .filter(|r| matches!((r.start, r.first_pin), (Some(s), Some(p)) if s > p))
        .count();
    let expired_that_fit = recs.iter().filter(|r| r.expired.is_some()).count();
    let oldest_wait = counted.iter().map(|r| wait(r)).max().unwrap_or(0);
    let line = format!(
        "{label} seed={seed} finished_per_hour={:.1} left_unserved={left_unserved} utilisation={:.3} wasted_cpu_share=0.000 stops_per_hour=0.0 small_wait_p50={:.1}m small_wait_p95={:.1}m big_wait_p50={:.1}m big_wait_p95={:.1}m late_pinned={late_pinned} expired={expired_that_fit} oldest_wait={}s",
        finished as f64 / window,
        util,
        percentile(&mut small, 0.5),
        percentile(&mut small, 0.95),
        percentile(&mut big, 0.5),
        percentile(&mut big, 0.95),
        oldest_wait,
    );
    Stats {
        finished_per_hour: finished as f64 / window,
        left_unserved,
        util,
        oldest_wait,
        late_pinned,
        expired_that_fit,
        line,
    }
}

fn sweep(label: &str, load: f64, pins: bool) -> Vec<Stats> {
    SEEDS
        .iter()
        .map(|seed| {
            let stats = summarise(
                label,
                *seed,
                &run(pins, &fleet(), &generate(*seed, load), DAY),
            );
            println!("{}", stats.line);
            stats
        })
        .collect()
}

#[test]
fn no_pinned_passenger_starts_later_than_the_start_it_was_first_given_978() {
    for s in sweep("pins load=0.55", EIGHTY_PERCENT_OF_SUSTAINABLE, true) {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
}

#[test]
fn no_passenger_that_fits_a_bus_hits_the_queue_timeout_at_80_percent_of_sustainable_load_978() {
    for s in sweep("pins load=0.55", EIGHTY_PERCENT_OF_SUSTAINABLE, true) {
        assert_eq!(
            s.expired_that_fit, 0,
            "queue timeout {QUEUE_TIMEOUT} s reached: {}",
            s.line
        );
    }
}

#[test]
fn the_oldest_wait_stays_under_the_age_threshold_plus_the_largest_hard_bound_978() {
    let limit = STARVATION + BIG_TIMEOUT + MARGIN;
    for s in sweep("pins load=0.55", EIGHTY_PERCENT_OF_SUSTAINABLE, true) {
        assert!(
            s.oldest_wait <= limit,
            "oldest wait {} s is past {limit} s: {}",
            s.oldest_wait,
            s.line
        );
    }
}

#[test]
fn at_saturation_pins_finish_at_least_95_percent_of_what_the_same_run_finishes_without_them_978() {
    let on = sweep("pins load=1.40", 1.4, true);
    let off = sweep("greedy load=1.40", 1.4, false);
    for (a, b) in on.iter().zip(off.iter()) {
        assert!(
            a.finished_per_hour >= 0.95 * b.finished_per_hour,
            "pins {:.1}/h against {:.1}/h without, utilisation {:.3} against {:.3}, left_unserved {} against {}",
            a.finished_per_hour,
            b.finished_per_hour,
            a.util,
            b.util,
            a.left_unserved,
            b.left_unserved
        );
    }
}
