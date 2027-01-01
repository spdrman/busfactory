#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::PassengerState;
use rig::{fleet, request};

const HORIZON: u64 = 28_800;
const DAY: u64 = 86_400;
const DEFAULT_PIN: u64 = 3600;
const SEEDS: [u64; 13] = [
    11, 4242, 90210, 101, 202, 303, 404, 505, 606, 707, 808, 909, 1010,
];
const PIN_TO_START_BOUND: u64 = 5580;
const OLDEST_AMD64_WAIT: u64 = 10_800;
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
    idle_while_fit: f64,
    oldest_wait: u64,
    late_pinned: usize,
    expired: usize,
    pin_to_start_max: u64,
    starved_while_free: usize,
    line: String,
}

fn generate(seed: u64, rates: (f64, f64, f64), horizon: u64) -> Vec<Job> {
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
            if t >= horizon as f64 {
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

async fn simulate(
    label: &str,
    seed: u64,
    rates: (f64, f64, f64),
    pins: Pins,
    horizon: u64,
) -> Stats {
    let jobs = generate(seed, rates, horizon);
    let pin_after = match pins {
        Pins::Off => u64::MAX,
        Pins::After(seconds) => seconds,
    };
    let fleet_table = match pins {
        Pins::Off => "[fleet]\npins = false\n".to_string(),
        Pins::After(seconds) => format!("[fleet]\npins = true\npin_after_seconds = {seconds}\n"),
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
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut mars_pin: Option<usize> = None;
    let mut cursor = 0;
    let mut starved_while_free = 0;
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
        idle_cpu_seconds += fit_free_cpu * (next.min(horizon) - now) as f64;
        if next > horizon {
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
            let sent = fleet.send(wanted);
            index.insert(sent.to_string(), next_job);
            ids.push(sent);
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
        if matches!(pins, Pins::After(_)) {
            let entries = fleet.coordinator.audit_since(0).unwrap();
            for entry in entries
                .iter()
                .filter(|e| matches!(e.kind.as_str(), "pin_set" | "pin_moved" | "pin_released"))
                .skip(cursor)
            {
                cursor += 1;
                let who = entry.detail["passenger"]
                    .as_str()
                    .and_then(|p| index.get(p).copied());
                match entry.kind.as_str() {
                    "pin_set" if entry.detail["bus"] == "mars" => mars_pin = who,
                    "pin_moved" => {
                        if entry.detail["from"] == "mars" {
                            mars_pin = None;
                        }
                        if entry.detail["to"] == "mars" {
                            mars_pin = who;
                        }
                    }
                    "pin_released" if entry.detail["bus"] == "mars" => mars_pin = None,
                    _ => {}
                }
            }
            if mars_pin.is_some_and(|j| tracks[j].start.is_some() || tracks[j].expired.is_some()) {
                mars_pin = None;
            }
            let eligible = queued
                .iter()
                .any(|&i| jobs[i].arch == Arch::Amd64 && now - jobs[i].arrive >= pin_after);
            if mars_pin.is_none() && eligible {
                starved_while_free += 1;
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
    let mut first_given: std::collections::HashMap<String, (u64, u64)> =
        std::collections::HashMap::new();
    let mut mars_sets: Vec<(usize, u64)> = Vec::new();
    for entry in fleet.coordinator.audit_since(0).unwrap() {
        if entry.kind != "pin_set" {
            continue;
        }
        let set_at = entry.at_ms.saturating_sub(BASE_MS) / 1000;
        if let (Some(who), Some(at)) = (
            entry.detail["passenger"].as_str(),
            entry.detail["start_at_ms"].as_u64(),
        ) {
            first_given
                .entry(who.to_string())
                .or_insert((at.saturating_sub(BASE_MS) / 1000, set_at));
        }
        if entry.detail["bus"] == "mars" {
            if let Some(j) = entry.detail["passenger"]
                .as_str()
                .and_then(|p| index.get(p).copied())
            {
                mars_sets.push((j, set_at));
            }
        }
    }
    let mut pin_to_start_max = 0;
    for (i, id) in ids.iter().enumerate() {
        let given = first_given.get(&id.to_string()).copied();
        tracks[i].promise = given.map(|(start, _)| start);
        if let Some((_, set_at)) = given {
            let ended = tracks[i].start.or(tracks[i].expired).unwrap_or(horizon);
            pin_to_start_max = pin_to_start_max.max(ended.saturating_sub(set_at));
        }
    }
    let oldest = (0..jobs.len())
        .filter(|&i| jobs[i].arch == Arch::Amd64 && jobs[i].arrive >= 3600)
        .max_by_key(|&i| tracks[i].start.or(tracks[i].expired).unwrap_or(horizon) - jobs[i].arrive);
    if let Some(o) = oldest {
        let ended = tracks[o].start.or(tracks[o].expired).unwrap_or(horizon);
        let ahead: Vec<String> = mars_sets
            .iter()
            .filter(|(j, set_at)| *j != o && *set_at >= jobs[o].arrive && *set_at <= ended)
            .map(|(j, set_at)| {
                format!(
                    "job{j}(cpu{} set@{set_at} start@{:?})",
                    jobs[*j].cpu, tracks[*j].start
                )
            })
            .collect();
        let own = mars_sets.iter().find(|(j, _)| *j == o).map(|(_, at)| *at);
        println!(
            "OLDEST {label} seed={seed} job{o} cpu{} arrive@{} pin_set@{own:?} start@{:?} mars_pins_set_meanwhile=[{}]",
            jobs[o].cpu,
            jobs[o].arrive,
            tracks[o].start,
            ahead.join(", ")
        );
    }
    summarise(
        label,
        seed,
        &jobs,
        &tracks,
        idle_cpu_seconds,
        horizon,
        (pin_to_start_max, starved_while_free),
    )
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
    horizon: u64,
    measured: (u64, usize),
) -> Stats {
    const CAPACITY: f64 = 24.0;
    const SKIP: u64 = 3600;
    let window = (horizon - SKIP) as f64 / 3600.0;
    let counted: Vec<usize> = (0..jobs.len())
        .filter(|&i| jobs[i].arrive >= SKIP)
        .collect();
    let end = |i: usize| tracks[i].start.map(|s| s + jobs[i].run);
    let finished = counted
        .iter()
        .filter(|&&i| end(i).is_some_and(|e| e <= horizon))
        .count();
    let left_unserved = counted
        .iter()
        .filter(|&&i| tracks[i].start.is_none())
        .count();
    let wait = |i: usize| tracks[i].start.or(tracks[i].expired).unwrap_or(horizon) - jobs[i].arrive;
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
    let finished_ok = |i: usize| end(i).is_some_and(|e| e <= horizon);
    let finished_of = |arch: Arch| {
        counted
            .iter()
            .filter(|&&i| jobs[i].arch == arch && finished_ok(i))
            .count() as f64
            / window
    };
    let amd64_finished_per_hour = finished_of(Arch::Amd64);
    let arm64_finished_per_hour = finished_of(Arch::Arm64);
    let big_expired = counted
        .iter()
        .filter(|&&i| jobs[i].big && tracks[i].expired.is_some())
        .count();
    let (pin_to_start_max, starved_while_free) = measured;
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
    let idle_while_fit = idle_cpu_seconds / (CAPACITY * horizon as f64);
    let mut big: Vec<f64> = counted
        .iter()
        .filter(|&&i| jobs[i].big)
        .map(|&i| wait(i) as f64)
        .collect();
    let used: f64 = (0..jobs.len())
        .filter_map(|i| {
            tracks[i].start.map(|s| {
                (end(i).unwrap().min(horizon) - s.min(horizon)) as f64 * jobs[i].cpu as f64
            })
        })
        .sum();
    let util = used / (CAPACITY * horizon as f64);
    let late_pinned = (0..jobs.len())
        .filter(|&i| match (tracks[i].promise, tracks[i].start) {
            (Some(p), Some(s)) => s > p,
            (Some(p), None) => tracks[i].expired.unwrap_or(horizon) > p,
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
            / (horizon as f64 / 3600.0)
    };
    let line = format!(
        "{label} seed={seed} finished_per_hour={:.1} finished_cpu_h_per_hour={finished_cpu_h_per_hour:.2} big_finished={big_finished} left_unserved={left_unserved} utilisation={:.3} idle_while_fit={idle_while_fit:.4} wasted_cpu_share=0.000 stops_per_hour=0.0 small_wait_p50={:.1}m amd64_small_wait_p50={amd64_small_wait_p50:.1}m arm64_small_wait_p50={arm64_small_wait_p50:.1}m small_wait_p95={:.1}m big_wait_p50={:.1}m big_wait_p95={:.1}m late_pinned={late_pinned} amd64_expired={expired} amd64_oldest_wait={oldest_wait}s arm64_oldest_wait={}s amd64_finished_per_hour={amd64_finished_per_hour:.1} arm64_finished_per_hour={arm64_finished_per_hour:.1} big_expired={big_expired} pin_to_start_max={pin_to_start_max}s starved_while_free={starved_while_free} amd64_offered_cpu_h={:.1} arm64_offered_cpu_h={:.1}",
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
        idle_while_fit,
        oldest_wait,
        late_pinned,
        expired,
        pin_to_start_max,
        starved_while_free,
        line,
    }
}

fn sweep(
    label: &'static str,
    rates: (f64, f64, f64),
    pins: Pins,
    horizon: u64,
    seeds: &[u64],
) -> Vec<Stats> {
    let mut all: Vec<Stats> = Vec::new();
    for group in seeds.chunks(3) {
        let runs: Vec<_> = group
            .iter()
            .map(|&seed| {
                std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(simulate(label, seed, rates, pins, horizon))
                })
            })
            .collect();
        for run in runs {
            let stats = run.join().unwrap();
            println!("{}", stats.line);
            all.push(stats);
        }
    }
    all
}

fn pinned_run(label: &'static str, rates: (f64, f64, f64), after: u64) -> Vec<Stats> {
    let all = sweep(label, rates, Pins::After(after), HORIZON, &SEEDS);
    for s in &all {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
    all
}

struct Today {
    finished_per_hour: [f64; 13],
    finished_cpu_h_per_hour: [f64; 13],
    small_wait_p50_minutes: [f64; 13],
    amd64_small_wait_p50_minutes: [f64; 13],
    idle_while_fit: [f64; 13],
    big_finished_per_hour: [f64; 13],
}

const TODAY_BUSY: Today = Today {
    finished_per_hour: [
        45.4, 43.3, 45.1, 46.9, 41.0, 40.4, 40.6, 43.6, 42.6, 43.3, 42.4, 42.1, 42.3,
    ],
    finished_cpu_h_per_hour: [
        20.38, 16.15, 17.57, 19.43, 17.15, 20.73, 15.83, 19.57, 17.79, 18.06, 18.13, 16.78, 19.01,
    ],
    small_wait_p50_minutes: [
        38.5, 15.9, 19.5, 24.2, 26.7, 43.3, 46.9, 22.6, 56.4, 31.7, 19.9, 27.7, 20.9,
    ],
    amd64_small_wait_p50_minutes: [
        4.9, 0.0, 0.0, 14.3, 0.0, 9.5, 0.0, 3.0, 0.0, 2.4, 0.0, 0.1, 8.8,
    ],
    idle_while_fit: [
        0.0283, 0.0230, 0.0309, 0.0359, 0.0162, 0.0232, 0.0265, 0.0214, 0.0199, 0.0275, 0.0313,
        0.0436, 0.0329,
    ],
    big_finished_per_hour: [
        1.0000, 0.5714, 0.2857, 0.5714, 0.5714, 1.1429, 0.4286, 1.0000, 0.5714, 0.2857, 0.4286,
        0.7143, 0.7143,
    ],
};
const TODAY_STEADY: Today = Today {
    finished_per_hour: [
        37.4, 32.3, 36.6, 36.4, 32.7, 34.9, 35.1, 30.9, 37.1, 31.7, 34.3, 32.6, 28.7,
    ],
    finished_cpu_h_per_hour: [
        13.92, 13.71, 19.55, 17.60, 15.38, 17.04, 17.55, 15.12, 18.48, 13.82, 17.03, 18.52, 13.71,
    ],
    small_wait_p50_minutes: [
        0.0, 0.0, 19.6, 12.4, 1.6, 0.0, 3.1, 0.0, 25.7, 0.0, 2.0, 13.8, 0.0,
    ],
    amd64_small_wait_p50_minutes: [
        0.0, 0.0, 50.6, 32.2, 0.0, 0.0, 0.0, 3.0, 32.1, 0.0, 5.5, 41.3, 2.3,
    ],
    idle_while_fit: [
        0.0136, 0.0126, 0.0302, 0.0483, 0.0146, 0.0117, 0.0147, 0.0205, 0.0517, 0.0252, 0.0248,
        0.0446, 0.0202,
    ],
    big_finished_per_hour: [
        0.2857, 0.5714, 1.1429, 0.7143, 0.7143, 0.7143, 0.8571, 0.7143, 1.1429, 0.4286, 0.7143,
        1.4286, 1.0000,
    ],
};
const TODAY_SATURATED: Today = Today {
    finished_per_hour: [
        58.4, 47.1, 51.0, 46.3, 48.4, 46.1, 48.9, 50.1, 50.0, 46.6, 48.7, 51.4, 43.6,
    ],
    finished_cpu_h_per_hour: [
        20.35, 19.39, 18.79, 20.37, 20.45, 17.94, 20.56, 17.73, 18.73, 18.05, 18.36, 18.91, 18.38,
    ],
    small_wait_p50_minutes: [
        61.1, 96.6, 117.8, 108.5, 65.3, 132.8, 75.5, 83.3, 113.7, 125.4, 114.8, 104.9, 83.0,
    ],
    amd64_small_wait_p50_minutes: [
        80.0, 122.2, 151.8, 147.0, 101.1, 163.2, 107.2, 92.6, 144.4, 145.6, 130.9, 126.8, 121.8,
    ],
    idle_while_fit: [
        0.0281, 0.0488, 0.0504, 0.0307, 0.0427, 0.0348, 0.0252, 0.0389, 0.0442, 0.0271, 0.0343,
        0.0209, 0.0617,
    ],
    big_finished_per_hour: [
        0.0000, 0.7143, 0.5714, 0.5714, 0.7143, 0.4286, 0.4286, 0.1429, 0.2857, 0.2857, 0.2857,
        0.2857, 0.5714,
    ],
};

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let all: Vec<f64> = values.collect();
    all.iter().sum::<f64>() / all.len() as f64
}

fn extra_bigs(s: &Stats, today: &Today, i: usize) -> f64 {
    (s.big_finished_per_hour - today.big_finished_per_hour[i]).max(0.0)
}

fn holds_against_today(all: &[Stats], today: &Today, label: &str, steady_state: bool) {
    for (i, s) in all.iter().enumerate() {
        assert_eq!(s.late_pinned, 0, "{label}: {}", s.line);
        let floor = 0.95 * today.finished_per_hour[i] - 14.0 * extra_bigs(s, today, i);
        assert!(
            s.finished_per_hour >= floor,
            "{label}: {:.1}/h under the floor {floor:.1}/h: {}",
            s.finished_per_hour,
            s.line
        );
        assert!(
            s.finished_cpu_h_per_hour >= 0.95 * today.finished_cpu_h_per_hour[i],
            "{label}: {:.2} cpu h/h against {:.2} today: {}",
            s.finished_cpu_h_per_hour,
            today.finished_cpu_h_per_hour[i],
            s.line
        );
        if steady_state {
            assert_eq!(
                s.expired, 0,
                "{label}: an amd64 passenger expired: {}",
                s.line
            );
            assert!(
                s.pin_to_start_max <= PIN_TO_START_BOUND,
                "{label}: a pin took {} s to start: {}",
                s.pin_to_start_max,
                s.line
            );
            assert_eq!(
                s.starved_while_free, 0,
                "{label}: an old amd64 passenger waited while MARS's pin was free: {}",
                s.line
            );
            assert!(
                s.oldest_wait <= OLDEST_AMD64_WAIT,
                "{label}: oldest amd64 wait {} s: {}",
                s.oldest_wait,
                s.line
            );
        } else {
            assert!(
                s.small_wait_p50 <= today.small_wait_p50_minutes[i] + 0.1,
                "{label}: {}",
                s.line
            );
        }
    }
    let mean_count_floor = 0.97 * mean(today.finished_per_hour.iter().copied())
        - mean(
            all.iter()
                .enumerate()
                .map(|(i, s)| 14.0 * extra_bigs(s, today, i)),
        );
    let mean_count = mean(all.iter().map(|s| s.finished_per_hour));
    assert!(
        mean_count >= mean_count_floor,
        "{label}: mean {mean_count:.2}/h under the mean floor {mean_count_floor:.2}/h"
    );
    let mean_work = mean(all.iter().map(|s| s.finished_cpu_h_per_hour));
    let mean_work_floor = 0.97 * mean(today.finished_cpu_h_per_hour.iter().copied());
    assert!(
        mean_work >= mean_work_floor,
        "{label}: mean {mean_work:.2} cpu h/h under {mean_work_floor:.2}"
    );
    if steady_state {
        let mean_idle = mean(all.iter().map(|s| s.idle_while_fit));
        let today_idle = mean(today.idle_while_fit.iter().copied());
        assert!(
            mean_idle <= today_idle + 0.01,
            "{label}: mean idle_while_fit {mean_idle:.4} against {today_idle:.4} today"
        );
    }
}

fn small_amd64_wait_holds(now: &[Stats], first_wait: &[Stats], today: &Today, label: &str) {
    let at_default = mean(now.iter().map(|s| s.amd64_small_wait_p50));
    let at_zero = mean(first_wait.iter().map(|s| s.amd64_small_wait_p50));
    let before = mean(today.amd64_small_wait_p50_minutes.iter().copied());
    assert!(
        at_default <= at_zero,
        "{label}: amd64 small wait p50 {at_default:.1} min against {at_zero:.1} at 0"
    );
    assert!(
        at_default <= before + 5.0,
        "{label}: amd64 small wait p50 {at_default:.1} min against {before:.1} today"
    );
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_pins_off_980() {
    sweep("busy pins=off", BUSY, Pins::Off, HORIZON, &SEEDS);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_pin_at_the_first_wait_980() {
    pinned_run("busy pin_after=0", BUSY, 0);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_pin_after_half_an_hour_980() {
    pinned_run("busy pin_after=1800", BUSY, 1800);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_pin_after_two_hours_980() {
    pinned_run("busy pin_after=7200", BUSY, 7200);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_with_the_default_pin_holds_against_today_980() {
    let now = pinned_run("busy pin_after=3600", BUSY, DEFAULT_PIN);
    holds_against_today(&now, &TODAY_BUSY, "busy", true);
    let first_wait = pinned_run("busy pin_after=0", BUSY, 0);
    small_amd64_wait_holds(&now, &first_wait, &TODAY_BUSY, "busy");
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_pins_off_980() {
    sweep("steady pins=off", STEADY, Pins::Off, HORIZON, &SEEDS);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_pin_at_the_first_wait_980() {
    pinned_run("steady pin_after=0", STEADY, 0);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_pin_after_half_an_hour_980() {
    pinned_run("steady pin_after=1800", STEADY, 1800);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_default_pin_holds_against_today_980() {
    let now = pinned_run("steady pin_after=3600", STEADY, DEFAULT_PIN);
    holds_against_today(&now, &TODAY_STEADY, "steady", true);
    let first_wait = pinned_run("steady pin_after=0", STEADY, 0);
    small_amd64_wait_holds(&now, &first_wait, &TODAY_STEADY, "steady");
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn saturated_with_pins_off_980() {
    sweep("saturated pins=off", SATURATED, Pins::Off, HORIZON, &SEEDS);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn saturated_with_the_default_pin_holds_against_today_980() {
    let all = pinned_run("saturated pin_after=3600", SATURATED, DEFAULT_PIN);
    holds_against_today(&all, &TODAY_SATURATED, "saturated", false);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_over_a_day_with_pins_off_980() {
    sweep("busy-day pins=off", BUSY, Pins::Off, DAY, &SEEDS[..3]);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_over_a_day_with_the_default_pin_980() {
    let all = sweep(
        "busy-day pin_after=3600",
        BUSY,
        Pins::After(DEFAULT_PIN),
        DAY,
        &SEEDS[..3],
    );
    for s in &all {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn busy_over_a_day_with_the_pin_after_two_hours_980() {
    let all = sweep(
        "busy-day pin_after=7200",
        BUSY,
        Pins::After(7200),
        DAY,
        &SEEDS[..3],
    );
    for s in &all {
        assert_eq!(s.late_pinned, 0, "{}", s.line);
    }
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn steady_with_the_pin_after_two_hours_980() {
    pinned_run("steady pin_after=7200", STEADY, 7200);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn saturated_with_the_pin_after_two_hours_holds_against_today_980() {
    let all = pinned_run("saturated pin_after=7200", SATURATED, 7200);
    holds_against_today(&all, &TODAY_SATURATED, "saturated", false);
}
