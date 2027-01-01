#[path = "common/pin_fleet_978.rs"]
mod rig;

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
const BASE_MS: u64 = 1_000_000_000;
const BUSY: (f64, f64, f64) = (55.0, 1.0, 0.55);
const STEADY: (f64, f64, f64) = (36.0, 1.0, 0.40);
const SATURATED: (f64, f64, f64) = (80.0, 1.0, 0.25);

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

#[derive(Clone, Copy)]
enum Pins {
    Off,
    After(u64),
}

struct Stats {
    finished_per_hour: f64,
    finished_cpu_h_per_hour: f64,
    small_wait_p50: f64,
    amd64_small_wait_p50: f64,
    big_finished_per_hour: f64,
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

async fn simulate(label: &str, seed: u64, rates: (f64, f64, f64), pins: Pins) -> Stats {
    let jobs = generate(seed, rates);
    let fleet_table = match pins {
        Pins::Off => "[fleet]\npins = false\n".to_string(),
        Pins::After(seconds) => format!("[fleet]\npin_after_seconds = {seconds}\n"),
    };
    let toml: String = BUSES
        .iter()
        .map(|(id, _, _)| format!("[buses.{id}]\ndisk_slots = {SLOTS}\n"))
        .chain([fleet_table])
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
    let mut idle_cpu_seconds = 0.0;
    let mut fit_free_cpu = 0.0;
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
            .filter(|at| *at > now)
            .min()
            .unwrap_or(u64::MAX);
        let next = next_arrival.min(next_end).min(next_expiry);
        idle_cpu_seconds += fit_free_cpu * (next.min(HORIZON) - now) as f64;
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
        fit_free_cpu = 0.0;
        for (b, (_, arch, cpus)) in BUSES.iter().enumerate() {
            let on_bus = running.iter().filter(|&&i| tracks[i].bus == b);
            let (used, heavy): (u64, u32) = on_bus.fold((0, 0), |(c, h), &i| {
                (c + jobs[i].cpu, h + jobs[i].heavy as u32)
            });
            let free = cpus - used;
            let fits = queued.iter().any(|&i| {
                jobs[i].arch == *arch && jobs[i].cpu <= free && (!jobs[i].heavy || heavy < SLOTS)
            });
            if fits {
                fit_free_cpu += free as f64;
            }
        }
    }
    let first_given: std::collections::HashMap<String, u64> = {
        let mut first = std::collections::HashMap::new();
        for pin in fleet.audited("pin_set") {
            if let (Some(who), Some(at)) = (pin["passenger"].as_str(), pin["start_at_ms"].as_u64())
            {
                first
                    .entry(who.to_string())
                    .or_insert(at.saturating_sub(BASE_MS) / 1000);
            }
        }
        first
    };
    for (i, id) in ids.iter().enumerate() {
        tracks[i].promise = first_given.get(&id.to_string()).copied();
    }
    summarise(label, seed, &jobs, &tracks, idle_cpu_seconds)
}

fn percentile(waits: &mut [f64], p: f64) -> f64 {
    if waits.is_empty() {
        return 0.0;
    }
    waits.sort_by(|a, b| a.partial_cmp(b).unwrap());
    waits[((waits.len() as f64 * p) as usize).min(waits.len() - 1)] / 60.0
}

fn summarise(
    label: &str,
    seed: u64,
    jobs: &[Job],
    tracks: &[Track],
    idle_cpu_seconds: f64,
) -> Stats {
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
    let small_of = |arch: Arch| {
        let mut waits: Vec<f64> = counted
            .iter()
            .filter(|&&i| !jobs[i].big && jobs[i].arch == arch)
            .map(|&i| wait(i) as f64)
            .collect();
        percentile(&mut waits, 0.5)
    };
    let amd64_small_wait_p50 = small_of(Arch::Amd64);
    let arm64_small_wait_p50 = small_of(Arch::Arm64);
    let finished_ok = |i: usize| end(i).is_some_and(|e| e <= HORIZON);
    let big_finished = counted
        .iter()
        .filter(|&&i| jobs[i].big && finished_ok(i))
        .count();
    let finished_cpu_h_per_hour = counted
        .iter()
        .filter(|&&i| finished_ok(i))
        .map(|&i| (jobs[i].cpu * jobs[i].run) as f64 / 3600.0)
        .sum::<f64>()
        / window;
    let idle_while_fit = idle_cpu_seconds / (CAPACITY * HORIZON as f64);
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
        "{label} seed={seed} finished_per_hour={:.1} finished_cpu_h_per_hour={finished_cpu_h_per_hour:.2} big_finished={big_finished} left_unserved={left_unserved} utilisation={:.3} idle_while_fit={idle_while_fit:.4} wasted_cpu_share=0.000 stops_per_hour=0.0 small_wait_p50={:.1}m amd64_small_wait_p50={amd64_small_wait_p50:.1}m arm64_small_wait_p50={arm64_small_wait_p50:.1}m small_wait_p95={:.1}m big_wait_p50={:.1}m big_wait_p95={:.1}m late_pinned={late_pinned} amd64_expired={expired} amd64_oldest_wait={oldest_wait}s arm64_oldest_wait={}s amd64_offered_cpu_h={:.1} arm64_offered_cpu_h={:.1}",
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
        finished_cpu_h_per_hour,
        amd64_small_wait_p50,
        big_finished_per_hour: big_finished as f64 / window,
        small_wait_p50,
        oldest_wait,
        late_pinned,
        expired,
        line,
    }
}

fn sweep(label: &'static str, rates: (f64, f64, f64), pins: Pins) -> Vec<Stats> {
    const SEEDS: [u64; 3] = [11, 4242, 90210];
    let runs: Vec<_> = SEEDS
        .iter()
        .map(|&seed| {
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(simulate(label, seed, rates, pins))
            })
        })
        .collect();
    let all: Vec<Stats> = runs.into_iter().map(|r| r.join().unwrap()).collect();
    for stats in &all {
        println!("{}", stats.line);
    }
    all
}

fn pinned_run(label: &'static str, rates: (f64, f64, f64), after: u64) -> Vec<Stats> {
    let all = sweep(label, rates, Pins::After(after));
    for s in &all {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
    all
}

struct Today {
    finished_per_hour: [f64; 3],
    finished_cpu_h_per_hour: [f64; 3],
    small_wait_p50_minutes: [f64; 3],
    big_finished_per_hour: [f64; 3],
}

const TODAY_BUSY: Today = Today {
    finished_per_hour: [45.4, 43.3, 45.1],
    finished_cpu_h_per_hour: [20.38, 16.15, 17.57],
    small_wait_p50_minutes: [38.5, 15.9, 19.5],
    big_finished_per_hour: [1.0, 4.0 / 7.0, 2.0 / 7.0],
};
const TODAY_STEADY: Today = Today {
    finished_per_hour: [37.4, 32.3, 36.6],
    finished_cpu_h_per_hour: [13.92, 13.71, 19.55],
    small_wait_p50_minutes: [0.0, 0.0, 19.6],
    big_finished_per_hour: [2.0 / 7.0, 4.0 / 7.0, 8.0 / 7.0],
};
const TODAY_SATURATED: Today = Today {
    finished_per_hour: [58.4, 47.1, 51.0],
    finished_cpu_h_per_hour: [20.35, 19.39, 18.79],
    small_wait_p50_minutes: [61.1, 96.6, 117.8],
    big_finished_per_hour: [0.0, 5.0 / 7.0, 4.0 / 7.0],
};

fn holds_against_today(all: &[Stats], today: &Today, label: &str) {
    const OLDEST_AMD64_WAIT: u64 = 7380;
    for (i, s) in all.iter().enumerate() {
        assert!(
            s.finished_per_hour >= 0.95 * today.finished_per_hour[i],
            "{label}: {:.1}/h against {:.1}/h today: {}",
            s.finished_per_hour,
            today.finished_per_hour[i],
            s.line
        );
        assert!(
            s.finished_cpu_h_per_hour >= 0.95 * today.finished_cpu_h_per_hour[i],
            "{label}: {:.2} cpu h/h against {:.2} today: {}",
            s.finished_cpu_h_per_hour,
            today.finished_cpu_h_per_hour[i],
            s.line
        );
        assert_eq!(
            s.expired, 0,
            "{label}: an amd64 passenger expired: {}",
            s.line
        );
        assert!(
            s.oldest_wait <= OLDEST_AMD64_WAIT,
            "{label}: oldest amd64 wait {} s: {}",
            s.oldest_wait,
            s.line
        );
    }
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_pins_off_980() {
    sweep("busy pins=off", BUSY, Pins::Off);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_pin_at_the_first_wait_980() {
    pinned_run("busy pin_after=0", BUSY, 0);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_pin_after_an_hour_980() {
    pinned_run("busy pin_after=3600", BUSY, 3600);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_default_pin_holds_against_today_980() {
    let now = pinned_run("busy pin_after=1800", BUSY, 1800);
    holds_against_today(&now, &TODAY_BUSY, "busy");
    let first_wait = pinned_run("busy pin_after=0", BUSY, 0);
    for (a, b) in now.iter().zip(&first_wait) {
        assert!(
            a.amd64_small_wait_p50 <= b.amd64_small_wait_p50,
            "{} against {}",
            a.line,
            b.line
        );
    }
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_pins_off_980() {
    sweep("steady pins=off", STEADY, Pins::Off);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_pin_at_the_first_wait_980() {
    pinned_run("steady pin_after=0", STEADY, 0);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_pin_after_an_hour_980() {
    pinned_run("steady pin_after=3600", STEADY, 3600);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_default_pin_holds_against_today_980() {
    let now = pinned_run("steady pin_after=1800", STEADY, 1800);
    holds_against_today(&now, &TODAY_STEADY, "steady");
    let first_wait = pinned_run("steady pin_after=0", STEADY, 0);
    for (a, b) in now.iter().zip(&first_wait) {
        assert!(
            a.amd64_small_wait_p50 <= b.amd64_small_wait_p50,
            "{} against {}",
            a.line,
            b.line
        );
    }
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn saturated_with_pins_off_980() {
    sweep("saturated pins=off", SATURATED, Pins::Off);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn saturated_with_the_default_pin_holds_against_today_980() {
    let all = pinned_run("saturated pin_after=1800", SATURATED, 1800);
    for (i, s) in all.iter().enumerate() {
        let extra_bigs =
            (s.big_finished_per_hour - TODAY_SATURATED.big_finished_per_hour[i]).max(0.0);
        let floor = 0.95 * TODAY_SATURATED.finished_per_hour[i] - 14.0 * extra_bigs;
        assert!(
            s.finished_per_hour >= floor,
            "{:.1}/h under the floor {floor:.1}/h: {}",
            s.finished_per_hour,
            s.line
        );
        assert!(
            s.finished_cpu_h_per_hour >= 0.95 * TODAY_SATURATED.finished_cpu_h_per_hour[i],
            "{}",
            s.line
        );
        assert!(
            s.small_wait_p50 <= TODAY_SATURATED.small_wait_p50_minutes[i] + 0.1,
            "{}",
            s.line
        );
    }
}
