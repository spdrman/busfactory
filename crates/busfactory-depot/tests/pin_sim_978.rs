#[path = "common/pin_fleet_978.rs"]
mod rig;

use std::sync::OnceLock;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::PassengerState;
use rig::{fleet, request};

const HORIZON: u64 = 28_800;
const SKIP: u64 = 3600;
const QUEUE_TIMEOUT: u64 = 10_800;
const SEEDS: [u64; 3] = [11, 4242, 90210];
const BUSY: (f64, f64) = (65.0, 1.9);
const SATURATED: (f64, f64) = (80.0, 1.0);
const BUSES: [(&str, Arch, u64); 3] = [
    ("mars", Arch::Amd64, 16),
    ("docker-desktop", Arch::Arm64, 4),
    ("colima", Arch::Arm64, 4),
];
const SLOTS: u32 = 3;
const CAPACITY: f64 = 24.0;
const BIG_CPU: u64 = 12;
const BIG_TIMEOUT: u64 = 3600;
const SMALL_TIMEOUT: u64 = 1800;
const MARGIN: u64 = 180;
const STARVATION: u64 = 3600;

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

#[derive(Clone)]
struct Job {
    arrive: u64,
    cpu: u64,
    heavy: bool,
    arch: Arch,
    big: bool,
    run: u64,
    timeout: u64,
}

struct Track {
    start: Option<u64>,
    expired: Option<u64>,
    promise: Option<u64>,
    bus: usize,
}

struct Stats {
    finished_per_hour: f64,
    left_unserved: usize,
    util: f64,
    oldest_wait: u64,
    late_pinned: usize,
    expired: usize,
    line: String,
}

fn generate(seed: u64, rates: (f64, f64)) -> Vec<Job> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut jobs: Vec<Job> = Vec::new();
    let small_rate = rates.0 / 3600.0;
    let big_rate = rates.1 / 3600.0;
    for (rate, big) in [(small_rate, false), (big_rate, true)] {
        let mut t = 0.0;
        loop {
            t += -(1.0 - rng.next()).ln() / rate;
            if t >= HORIZON as f64 {
                break;
            }
            let (cpu, heavy, arch, median, sigma, timeout) = if big {
                (BIG_CPU, true, Arch::Amd64, 1500.0, 0.3, BIG_TIMEOUT)
            } else {
                let cpu = [1, 2, 4][(rng.next() * 3.0) as usize];
                let heavy = rng.next() < 0.2;
                let arch = if rng.next() < 0.25 {
                    Arch::Arm64
                } else {
                    Arch::Amd64
                };
                (cpu, heavy, arch, 480.0, 0.6, SMALL_TIMEOUT)
            };
            let run = ((median * (sigma * rng.normal()).exp()) as u64).clamp(30, timeout);
            jobs.push(Job {
                arrive: t as u64,
                cpu,
                heavy,
                arch,
                big,
                run,
                timeout,
            });
        }
    }
    jobs.sort_by_key(|j| j.arrive);
    jobs
}

fn promise_for(jobs: &[Job], tracks: &[Track], running: &[usize], waiting: usize) -> u64 {
    let want = &jobs[waiting];
    let mut best = u64::MAX;
    for (b, (_, arch, cpus)) in BUSES.iter().enumerate() {
        if *arch != want.arch || want.cpu > *cpus {
            continue;
        }
        let mut here: Vec<(u64, u64, u32)> = running
            .iter()
            .filter(|&&i| tracks[i].bus == b)
            .map(|&i| {
                (
                    tracks[i].start.unwrap() + jobs[i].timeout,
                    jobs[i].cpu,
                    jobs[i].heavy as u32,
                )
            })
            .collect();
        here.sort();
        let mut free_cpu = *cpus - here.iter().map(|h| h.1).sum::<u64>();
        let mut free_slots = SLOTS - here.iter().map(|h| h.2).sum::<u32>();
        let need_slot = want.heavy as u32;
        let mut s = None;
        if free_cpu >= want.cpu && free_slots >= need_slot {
            s = Some(0);
        }
        for (end, cpu, slot) in here {
            if s.is_some() {
                break;
            }
            free_cpu += cpu;
            free_slots += slot;
            if free_cpu >= want.cpu && free_slots >= need_slot {
                s = Some(end);
            }
        }
        if let Some(s) = s {
            best = best.min(s);
        }
    }
    best
}

async fn simulate(label: &str, seed: u64, rates: (f64, f64)) -> Stats {
    let jobs = generate(seed, rates);
    let toml: String = BUSES
        .iter()
        .map(|(id, _, _)| format!("[buses.{id}]\ndisk_slots = {SLOTS}\n"))
        .collect();
    let fleet = fleet(&BUSES, &toml).await;
    let mut tracks: Vec<Track> = jobs
        .iter()
        .map(|_| Track {
            start: None,
            expired: None,
            promise: None,
            bus: 0,
        })
        .collect();
    let mut ids = Vec::new();
    let mut next_job = 0;
    let mut queued: Vec<usize> = Vec::new();
    let mut running: Vec<usize> = Vec::new();
    let mut now = 0;
    loop {
        let next_arrival = jobs.get(next_job).map_or(u64::MAX, |j| j.arrive);
        let next_end = running
            .iter()
            .map(|&i| tracks[i].start.unwrap() + jobs[i].run)
            .min()
            .unwrap_or(u64::MAX);
        let next_expiry = queued
            .iter()
            .map(|&i| jobs[i].arrive + QUEUE_TIMEOUT + 1)
            .min()
            .unwrap_or(u64::MAX);
        let next = next_arrival.min(next_end).min(next_expiry);
        if next > HORIZON {
            break;
        }
        fleet.advance_seconds(next - now);
        now = next;
        for i in running.clone() {
            if tracks[i].start.unwrap() + jobs[i].run <= now {
                fleet.backend.finish(
                    &busfactory_depot_core::driver::service_name("local", ids[i], 1),
                    0,
                );
                running.retain(|&r| r != i);
            }
        }
        while next_job < jobs.len() && jobs[next_job].arrive <= now {
            let job = &jobs[next_job];
            let mut wanted = request(&format!("job-{next_job}"), job.arch, job.cpu, job.timeout);
            if !job.heavy {
                wanted["profile"] = "docs".into();
            }
            ids.push(fleet.send(wanted));
            queued.push(next_job);
            next_job += 1;
        }
        fleet.tick().await;
        for i in queued.clone() {
            let status = fleet.status(ids[i]);
            match status.state {
                PassengerState::Queued => {}
                PassengerState::Running
                | PassengerState::Starting
                | PassengerState::Submitted
                | PassengerState::Collecting
                | PassengerState::Succeeded => {
                    let bus = status.trip.bus_id.as_deref().unwrap_or_default().to_owned();
                    tracks[i].bus = BUSES.iter().position(|b| b.0 == bus).unwrap_or(0);
                    tracks[i].start = Some(now);
                    queued.retain(|&q| q != i);
                    running.push(i);
                }
                _ => {
                    tracks[i].expired = Some(now);
                    queued.retain(|&q| q != i);
                }
            }
        }
        for arch in [Arch::Amd64, Arch::Arm64] {
            let oldest = queued
                .iter()
                .copied()
                .filter(|&i| jobs[i].arch == arch)
                .min();
            if let Some(i) = oldest {
                if tracks[i].promise.is_none() {
                    let s = promise_for(&jobs, &tracks, &running, i);
                    if s != u64::MAX {
                        tracks[i].promise = Some(s);
                    }
                }
            }
        }
    }
    summarise(label, seed, &jobs, &tracks)
}

fn percentile(waits: &mut [f64], p: f64) -> f64 {
    if waits.is_empty() {
        return 0.0;
    }
    waits.sort_by(|a, b| a.partial_cmp(b).unwrap());
    waits[((waits.len() as f64 * p) as usize).min(waits.len() - 1)] / 60.0
}

fn summarise(label: &str, seed: u64, jobs: &[Job], tracks: &[Track]) -> Stats {
    let window = (HORIZON - SKIP) as f64 / 3600.0;
    let counted: Vec<usize> = (0..jobs.len())
        .filter(|&i| jobs[i].arrive >= SKIP)
        .collect();
    let end = |i: usize| tracks[i].start.map(|s| s + jobs[i].run);
    let finished = counted
        .iter()
        .filter(|&&i| end(i).is_some_and(|e| e <= HORIZON))
        .count();
    let left_unserved = counted
        .iter()
        .filter(|&&i| tracks[i].start.is_none())
        .count();
    let wait = |i: usize| tracks[i].start.or(tracks[i].expired).unwrap_or(HORIZON) - jobs[i].arrive;
    let mut small: Vec<f64> = counted
        .iter()
        .filter(|&&i| !jobs[i].big)
        .map(|&i| wait(i) as f64)
        .collect();
    let mut big: Vec<f64> = counted
        .iter()
        .filter(|&&i| jobs[i].big)
        .map(|&i| wait(i) as f64)
        .collect();
    let used: f64 = (0..jobs.len())
        .filter_map(|i| {
            tracks[i].start.map(|s| {
                (end(i).unwrap().min(HORIZON) - s.min(HORIZON)) as f64 * jobs[i].cpu as f64
            })
        })
        .sum();
    let util = used / (CAPACITY * HORIZON as f64);
    let late_pinned = (0..jobs.len())
        .filter(|&i| match (tracks[i].promise, tracks[i].start) {
            (Some(p), Some(s)) => s > p,
            (Some(p), None) => tracks[i].expired.unwrap_or(HORIZON) > p,
            _ => false,
        })
        .count();
    let expired = tracks.iter().filter(|t| t.expired.is_some()).count();
    let oldest_wait = counted.iter().map(|&i| wait(i)).max().unwrap_or(0);
    let line = format!(
        "{label} seed={seed} finished_per_hour={:.1} left_unserved={left_unserved} utilisation={:.3} wasted_cpu_share=0.000 stops_per_hour=0.0 small_wait_p50={:.1}m small_wait_p95={:.1}m big_wait_p50={:.1}m big_wait_p95={:.1}m late_pinned={late_pinned} expired={expired} oldest_wait={oldest_wait}s",
        finished as f64 / window,
        util,
        percentile(&mut small, 0.5),
        percentile(&mut small, 0.95),
        percentile(&mut big, 0.5),
        percentile(&mut big, 0.95),
    );
    Stats {
        finished_per_hour: finished as f64 / window,
        left_unserved,
        util,
        oldest_wait,
        late_pinned,
        expired,
        line,
    }
}

fn sweep(label: &'static str, rates: (f64, f64)) -> Vec<Stats> {
    let runs: Vec<_> = SEEDS
        .iter()
        .map(|&seed| {
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(simulate(label, seed, rates))
            })
        })
        .collect();
    let all: Vec<Stats> = runs.into_iter().map(|r| r.join().unwrap()).collect();
    for stats in &all {
        println!("{}", stats.line);
    }
    all
}

fn busy() -> &'static Vec<Stats> {
    static RUN: OnceLock<Vec<Stats>> = OnceLock::new();
    RUN.get_or_init(|| sweep("dispatch busy", BUSY))
}

fn saturated() -> &'static Vec<Stats> {
    static RUN: OnceLock<Vec<Stats>> = OnceLock::new();
    RUN.get_or_init(|| sweep("dispatch saturated", SATURATED))
}

#[test]
fn no_pinned_passenger_starts_later_than_the_start_it_was_first_given_978() {
    for s in busy() {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
}

#[test]
fn no_passenger_that_fits_a_bus_hits_the_queue_timeout_at_the_busy_load_978() {
    for s in busy() {
        assert_eq!(
            s.expired, 0,
            "queue timeout {QUEUE_TIMEOUT} s reached: {}",
            s.line
        );
    }
}

#[test]
fn the_oldest_wait_stays_under_the_age_threshold_plus_the_largest_hard_bound_978() {
    let limit = STARVATION + BIG_TIMEOUT + MARGIN;
    for s in busy() {
        assert!(
            s.oldest_wait <= limit,
            "oldest wait {} s is past {limit} s: {}",
            s.oldest_wait,
            s.line
        );
    }
}

#[test]
fn at_saturation_finished_per_hour_stays_within_95_percent_of_a_run_without_reservations_978() {
    fn greedy_per_hour(seed: u64) -> f64 {
        let jobs = generate(seed, SATURATED);
        let mut cpu: Vec<u64> = BUSES.iter().map(|b| b.2).collect();
        let mut slots = [SLOTS; 3];
        let mut running: Vec<(u64, usize, u64, u32)> = Vec::new();
        let mut queued: Vec<usize> = Vec::new();
        let mut next_job = 0;
        let mut finished = 0;
        let mut now;
        loop {
            let next_arrival = jobs.get(next_job).map_or(u64::MAX, |j| j.arrive);
            let next_end = running.iter().map(|r| r.0).min().unwrap_or(u64::MAX);
            let next_expiry = queued
                .iter()
                .map(|&i| jobs[i].arrive + QUEUE_TIMEOUT + 1)
                .min()
                .unwrap_or(u64::MAX);
            let next = next_arrival.min(next_end).min(next_expiry);
            if next > HORIZON {
                break;
            }
            now = next;
            for r in running.clone().into_iter().filter(|r| r.0 <= now) {
                cpu[r.1] += r.2;
                slots[r.1] += r.3;
                if r.0 >= SKIP {
                    finished += 1;
                }
                running.retain(|x| *x != r);
            }
            queued.retain(|&i| jobs[i].arrive + QUEUE_TIMEOUT >= now);
            while next_job < jobs.len() && jobs[next_job].arrive <= now {
                queued.push(next_job);
                next_job += 1;
            }
            for i in queued.clone() {
                let j = &jobs[i];
                let slot = j.heavy as u32;
                let bus = (0..3)
                    .filter(|&b| BUSES[b].1 == j.arch && cpu[b] >= j.cpu && slots[b] >= slot)
                    .max_by_key(|&b| cpu[b]);
                if let Some(b) = bus {
                    cpu[b] -= j.cpu;
                    slots[b] -= slot;
                    running.push((now + j.run, b, j.cpu, slot));
                    queued.retain(|&q| q != i);
                }
            }
        }
        finished as f64 / ((HORIZON - SKIP) as f64 / 3600.0)
    }
    for (s, seed) in saturated().iter().zip(SEEDS) {
        let without = greedy_per_hour(seed);
        println!("greedy reference seed={seed} finished_per_hour={without:.1}");
        assert!(
            s.finished_per_hour >= 0.95 * without,
            "{:.1}/h against {without:.1}/h without reservations, utilisation {:.3}, left_unserved {}: {}",
            s.finished_per_hour,
            s.util,
            s.left_unserved,
            s.line
        );
    }
}
