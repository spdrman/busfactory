#[path = "common/pin_fleet_978.rs"]
mod rig;

use std::sync::OnceLock;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::PassengerState;
use rig::{fleet, request};

const HORIZON: u64 = 28_800;
const QUEUE_TIMEOUT: u64 = 10_800;
const BUSES: [(&str, Arch, u64); 3] = [
    ("mars", Arch::Amd64, 16),
    ("docker-desktop", Arch::Arm64, 4),
    ("colima", Arch::Arm64, 4),
];
const SLOTS: u32 = 3;
const BIG_TIMEOUT: u64 = 3600;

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
    small_wait_p50: f64,
    left_unserved: usize,
    util: f64,
    oldest_wait: u64,
    late_pinned: usize,
    expired: usize,
    line: String,
}

fn generate(seed: u64, rates: (f64, f64, f64)) -> Vec<Job> {
    const BIG_CPU: u64 = 12;
    const SMALL_TIMEOUT: u64 = 1800;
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
                let arch = if rng.next() < rates.2 {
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

async fn simulate(label: &str, seed: u64, rates: (f64, f64, f64)) -> Stats {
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
    const CAPACITY: f64 = 24.0;
    const SKIP: u64 = 3600;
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
    let expired = (0..jobs.len())
        .filter(|&i| jobs[i].arch == Arch::Amd64 && tracks[i].expired.is_some())
        .count();
    let oldest_of = |arch: Arch| {
        counted
            .iter()
            .filter(|&&i| jobs[i].arch == arch)
            .map(|&i| wait(i))
            .max()
            .unwrap_or(0)
    };
    let oldest_wait = oldest_of(Arch::Amd64);
    let small_wait_p50 = percentile(&mut small, 0.5);
    let offered = |arch: Arch| {
        jobs.iter()
            .filter(|j| j.arch == arch)
            .map(|j| (j.cpu * j.run) as f64)
            .sum::<f64>()
            / 3600.0
            / (HORIZON as f64 / 3600.0)
    };
    let line = format!(
        "{label} seed={seed} finished_per_hour={:.1} left_unserved={left_unserved} utilisation={:.3} wasted_cpu_share=0.000 stops_per_hour=0.0 small_wait_p50={:.1}m small_wait_p95={:.1}m big_wait_p50={:.1}m big_wait_p95={:.1}m late_pinned={late_pinned} amd64_expired={expired} amd64_oldest_wait={oldest_wait}s arm64_oldest_wait={}s amd64_offered_cpu_h={:.1} arm64_offered_cpu_h={:.1}",
        finished as f64 / window,
        util,
        small_wait_p50,
        percentile(&mut small, 0.95),
        percentile(&mut big, 0.5),
        percentile(&mut big, 0.95),
        oldest_of(Arch::Arm64),
        offered(Arch::Amd64),
        offered(Arch::Arm64),
    );
    Stats {
        finished_per_hour: finished as f64 / window,
        small_wait_p50,
        left_unserved,
        util,
        oldest_wait,
        late_pinned,
        expired,
        line,
    }
}

fn sweep(label: &'static str, rates: (f64, f64, f64)) -> Vec<Stats> {
    const SEEDS: [u64; 3] = [11, 4242, 90210];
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
    RUN.get_or_init(|| sweep("dispatch busy", (55.0, 1.0, 0.55)))
}

#[test]
#[ignore = "red until #980"]
fn no_pinned_passenger_starts_later_than_the_start_it_was_first_given_978() {
    for s in busy() {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
}

#[test]
#[ignore = "slow simulation (about 15 minutes), run with --ignored"]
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
#[ignore = "red until #980"]
fn the_oldest_wait_stays_under_the_age_threshold_plus_the_largest_hard_bound_978() {
    const STARVATION: u64 = 3600;
    const MARGIN: u64 = 180;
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
#[ignore = "slow simulation (about 15 minutes), run with --ignored"]
fn at_saturation_finished_and_small_wait_stay_within_todays_dispatch_978() {
    let todays_finished_per_hour = [58.4, 47.1, 51.0];
    let todays_small_wait_p50_minutes = [61.1, 96.6, 117.8];
    for (i, s) in sweep("dispatch saturated", (80.0, 1.0, 0.25))
        .iter()
        .enumerate()
    {
        assert!(
            s.finished_per_hour >= 0.95 * todays_finished_per_hour[i],
            "{:.1}/h against {:.1}/h today, utilisation {:.3}, left_unserved {}: {}",
            s.finished_per_hour,
            todays_finished_per_hour[i],
            s.util,
            s.left_unserved,
            s.line
        );
        assert!(
            s.small_wait_p50 <= todays_small_wait_p50_minutes[i] + 0.1,
            "small wait p50 {:.1} m is above today's {:.1} m: {}",
            s.small_wait_p50,
            todays_small_wait_p50_minutes[i],
            s.line
        );
    }
}
