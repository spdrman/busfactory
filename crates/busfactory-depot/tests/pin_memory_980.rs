#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::PassengerState;
use rig::{fleet_sized, GIB};

const HORIZON: u64 = 43_200;
const SKIP: u64 = 3600;
const PER_HOUR: f64 = 77.0;
const LIGHTER_PER_HOUR: f64 = 66.0;
const BUSES: [(&str, Arch, u64, u64); 3] = [
    ("mars", Arch::Amd64, 16, 30),
    ("docker-desktop", Arch::Arm64, 6, 20),
    ("colima", Arch::Arm64, 8, 11),
];
const SEEDS: [u64; 5] = [11, 4242, 90210, 101, 202];
const OFF: &str = "[fleet]\npins = false\n";
const HALF_HOUR: &str = "[fleet]\npins = true\npin_after_seconds = 1800\n";
const HOUR: &str = "[fleet]\npins = true\npin_after_seconds = 3600\n";
const TWO_HOURS: &str = "[fleet]\npins = true\npin_after_seconds = 7200\n";
const BIG_GIB: u64 = 10;
const SMALL_GIB: u64 = 4;
const POOL: [(u64, u64, u64, u64, u8); 143] = [
    (10, 2, 148, 2400, 0),
    (4, 4, 44, 7200, 1),
    (10, 2, 50, 2400, 0),
    (6, 4, 293, 2400, 1),
    (3, 2, 5, 7200, 1),
    (10, 2, 66, 2400, 2),
    (10, 2, 22, 2400, 2),
    (10, 2, 20, 2400, 2),
    (10, 2, 235, 1800, 0),
    (10, 2, 133, 2400, 0),
    (10, 2, 279, 5400, 2),
    (4, 4, 417, 10800, 1),
    (10, 2, 746, 5400, 2),
    (4, 4, 31, 7200, 1),
    (6, 4, 44, 2400, 1),
    (4, 2, 1932, 7200, 1),
    (10, 2, 296, 5400, 2),
    (8, 4, 670, 10800, 1),
    (4, 4, 101, 3600, 1),
    (10, 2, 130, 2400, 0),
    (3, 2, 5, 7200, 1),
    (3, 2, 5, 7200, 1),
    (10, 2, 163, 1800, 0),
    (4, 4, 661, 7200, 1),
    (10, 2, 44, 2400, 2),
    (10, 2, 127, 2400, 0),
    (10, 2, 265, 1800, 0),
    (10, 4, 306, 2700, 0),
    (6, 4, 153, 10200, 1),
    (10, 2, 5, 1800, 1),
    (10, 2, 217, 3600, 2),
    (6, 4, 1104, 10200, 1),
    (10, 2, 220, 3600, 2),
    (4, 2, 40, 5400, 1),
    (10, 2, 167, 3600, 2),
    (4, 2, 38, 5400, 1),
    (6, 4, 10, 10200, 1),
    (10, 2, 167, 2400, 0),
    (10, 2, 59, 7200, 2),
    (6, 4, 251, 10200, 1),
    (4, 2, 63, 5400, 1),
    (4, 4, 35, 3600, 1),
    (10, 4, 514, 2700, 0),
    (6, 4, 2707, 10200, 1),
    (10, 2, 115, 7200, 0),
    (10, 2, 169, 9000, 0),
    (10, 2, 230, 3600, 2),
    (10, 2, 818, 14400, 0),
    (6, 4, 1415, 10200, 1),
    (10, 2, 440, 14400, 0),
    (10, 2, 228, 3600, 2),
    (10, 2, 249, 3600, 2),
    (10, 2, 264, 14400, 0),
    (10, 2, 448, 5400, 2),
    (4, 4, 24, 3600, 1),
    (10, 6, 1556, 21600, 1),
    (10, 2, 447, 5400, 2),
    (6, 4, 2413, 10200, 1),
    (4, 4, 22, 3600, 1),
    (6, 4, 1100, 10200, 1),
    (10, 2, 361, 14400, 0),
    (10, 2, 498, 14400, 0),
    (10, 2, 447, 5400, 2),
    (10, 2, 489, 5400, 2),
    (10, 2, 193, 14400, 0),
    (10, 2, 2426, 14400, 0),
    (10, 2, 531, 14400, 0),
    (4, 4, 18, 3600, 1),
    (6, 4, 1434, 10200, 1),
    (10, 2, 960, 14400, 0),
    (4, 4, 16, 3600, 1),
    (6, 4, 2375, 10200, 1),
    (10, 2, 855, 14400, 0),
    (6, 4, 987, 10200, 1),
    (4, 4, 40, 7200, 1),
    (4, 4, 172, 7200, 1),
    (4, 2, 5, 7200, 1),
    (2, 1, 27, 7200, 1),
    (4, 2, 10, 3600, 1),
    (10, 2, 305, 1800, 0),
    (6, 4, 104, 10200, 1),
    (4, 4, 31, 10800, 1),
    (8, 4, 49, 10800, 1),
    (8, 4, 50, 10800, 1),
    (10, 2, 141, 2400, 0),
    (10, 2, 5, 3600, 0),
    (10, 2, 248, 14400, 0),
    (10, 2, 221, 14400, 0),
    (8, 4, 85, 7200, 1),
    (10, 2, 1912, 14400, 0),
    (10, 2, 76, 3600, 0),
    (10, 2, 762, 14400, 0),
    (10, 2, 184, 14400, 0),
    (6, 2, 662, 3600, 1),
    (4, 2, 186, 5400, 0),
    (10, 2, 284, 5400, 2),
    (6, 2, 99, 3600, 0),
    (4, 2, 189, 1800, 0),
    (4, 2, 191, 5400, 0),
    (6, 2, 661, 9000, 0),
    (4, 2, 6, 1800, 0),
    (4, 2, 159, 1800, 0),
    (4, 2, 107, 1800, 0),
    (4, 2, 252, 1800, 0),
    (8, 2, 169, 2400, 0),
    (6, 2, 80, 3600, 0),
    (8, 4, 84, 7200, 1),
    (10, 2, 1366, 5400, 0),
    (6, 2, 187, 1800, 0),
    (6, 2, 199, 1800, 0),
    (10, 2, 343, 5400, 0),
    (4, 2, 120, 1800, 0),
    (4, 2, 177, 1800, 0),
    (3, 2, 701, 3600, 1),
    (6, 2, 142, 3600, 0),
    (6, 4, 128, 2700, 0),
    (6, 2, 220, 1800, 0),
    (8, 4, 449, 3600, 0),
    (4, 2, 284, 5400, 0),
    (6, 2, 203, 1800, 0),
    (8, 2, 235, 3600, 0),
    (4, 2, 268, 1800, 0),
    (6, 2, 63, 3600, 0),
    (6, 4, 411, 2700, 0),
    (4, 2, 185, 1800, 0),
    (8, 2, 201, 3600, 0),
    (6, 2, 410, 7200, 0),
    (6, 2, 242, 3600, 0),
    (6, 4, 482, 2700, 0),
    (6, 2, 117, 1800, 0),
    (8, 2, 142, 3600, 0),
    (8, 4, 93, 3600, 0),
    (5, 4, 5, 2700, 0),
    (6, 2, 198, 1800, 0),
    (6, 2, 167, 3600, 0),
    (8, 4, 270, 5400, 1),
    (8, 2, 265, 3600, 0),
    (8, 2, 171, 10800, 0),
    (8, 2, 157, 10800, 0),
    (8, 2, 39, 10800, 0),
    (3, 2, 138, 3600, 0),
    (8, 2, 12, 10800, 0),
    (6, 2, 97, 3600, 0),
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
}

struct Job {
    arrive: u64,
    cpu: u64,
    gib: u64,
    run: u64,
    timeout: u64,
    arch: Arch,
    arch_pinned: bool,
    bench: bool,
    start: Option<u64>,
    expired: Option<u64>,
    promise: Option<u64>,
}

fn generate(seed: u64, halve: bool, per_hour: f64) -> Vec<Job> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut jobs = Vec::new();
    let mut t = 0.0;
    loop {
        t += -(1.0 - rng.next()).ln() / (per_hour / 3600.0);
        if t >= HORIZON as f64 {
            break;
        }
        let (gib, cpu, run, timeout, kind) = POOL[(rng.next() * POOL.len() as f64) as usize];
        let arch = match kind {
            1 => Arch::Amd64,
            2 => Arch::Arm64,
            _ if rng.next() < 0.5 => Arch::Amd64,
            _ => Arch::Arm64,
        };
        let bench = arch == Arch::Arm64 && kind == 2 && gib >= BIG_GIB && rng.next() < 0.1;
        jobs.push(Job {
            arrive: t as u64,
            cpu,
            gib: if halve { gib.div_ceil(2) } else { gib },
            run: run.min(timeout),
            timeout,
            arch,
            arch_pinned: kind != 0,
            bench,
            start: None,
            expired: None,
            promise: None,
        });
    }
    jobs
}

fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[((values.len() as f64 * p) as usize).min(values.len() - 1)]
}

struct Row {
    seed: u64,
    finished_per_hour: f64,
    big_expired: usize,
    big_wait_p95: f64,
    big_wait_max: f64,
    small_wait_p50: f64,
    late_pinned: usize,
    line: String,
}

async fn simulate(label: &str, seed: u64, fleet_table: &str, halve: bool, per_hour: f64) -> Row {
    let mut jobs = generate(seed, halve, per_hour);
    let toml: String = format!("[buses.colima]\nlabels = [\"bench\"]\n{fleet_table}");
    let fleet = fleet_sized(&BUSES, &toml).await;
    let mut ids: Vec<busfactory_depot_core::TicketId> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut next_job = 0;
    let mut queued: Vec<usize> = Vec::new();
    let mut running: Vec<usize> = Vec::new();
    let mut now = 0;
    loop {
        let next_arrival = jobs.get(next_job).map_or(u64::MAX, |j| j.arrive);
        let next_end = running
            .iter()
            .map(|&i| jobs[i].start.unwrap() + jobs[i].run)
            .min()
            .unwrap_or(u64::MAX);
        let next_expiry = queued
            .iter()
            .map(|&i| jobs[i].arrive + 10_801)
            .filter(|at| *at > now)
            .min()
            .unwrap_or(u64::MAX);
        let next = next_arrival.min(next_end).min(next_expiry);
        if next > HORIZON {
            break;
        }
        fleet.advance_seconds(next - now);
        now = next;
        for i in running.clone() {
            if jobs[i].start.unwrap() + jobs[i].run <= now {
                fleet.backend.finish(
                    &busfactory_depot_core::driver::service_name("local", ids[i], 1),
                    0,
                );
                running.retain(|&r| r != i);
            }
        }
        while next_job < jobs.len() && jobs[next_job].arrive <= now {
            let job = &jobs[next_job];
            let (image, platform) = match job.arch {
                Arch::Amd64 => ("rust", "amd64"),
                Arch::Arm64 => ("rust-arm64", "arm64"),
            };
            let mut wanted = serde_json::json!({
                "argv": ["cargo", "test"],
                "image": image,
                "resources": {"nano_cpus": job.cpu * 1_000_000_000, "memory_bytes": job.gib * GIB},
                "execution_timeout_seconds": job.timeout,
                "idempotency_key": format!("job-{next_job}"),
                "profile": "docs",
            });
            if job.arch_pinned || job.arch == Arch::Arm64 {
                wanted["platform"] = serde_json::json!({"arch": platform});
            }
            if job.bench {
                wanted["requires"] = serde_json::json!(["bench"]);
            }
            let sent = fleet.send(wanted);
            index.insert(sent.to_string(), next_job);
            ids.push(sent);
            queued.push(next_job);
            next_job += 1;
        }
        fleet.tick().await;
        for i in queued.clone() {
            match fleet.status(ids[i]).state {
                PassengerState::Queued => {}
                PassengerState::Running
                | PassengerState::Starting
                | PassengerState::Submitted
                | PassengerState::Collecting
                | PassengerState::Succeeded => {
                    jobs[i].start = Some(now);
                    queued.retain(|&q| q != i);
                    running.push(i);
                }
                _ => {
                    jobs[i].expired = Some(now);
                    queued.retain(|&q| q != i);
                }
            }
        }
    }
    let base_ms = 1_000_000_000;
    for entry in fleet.coordinator.audit_since(0).unwrap() {
        if entry.kind != "pin_set" {
            continue;
        }
        if let (Some(who), Some(at)) = (
            entry.detail["passenger"].as_str(),
            entry.detail["start_at_ms"].as_u64(),
        ) {
            if let Some(&i) = index.get(who) {
                jobs[i]
                    .promise
                    .get_or_insert(at.saturating_sub(base_ms) / 1000);
            }
        }
    }
    let window = (HORIZON - SKIP) as f64 / 3600.0;
    let counted: Vec<&Job> = jobs.iter().filter(|j| j.arrive >= SKIP).collect();
    let wait = |j: &Job| (j.start.or(j.expired).unwrap_or(HORIZON) - j.arrive) as f64;
    let done = |j: &&Job| j.start.is_some_and(|s| s + j.run <= HORIZON);
    let waits_of = |keep: &dyn Fn(&Job) -> bool| -> Vec<f64> {
        counted
            .iter()
            .filter(|j| keep(j))
            .map(|j| wait(j))
            .collect()
    };
    let big = |j: &Job| j.gib >= if halve { BIG_GIB / 2 } else { BIG_GIB };
    let small = |j: &Job| j.gib <= if halve { SMALL_GIB / 2 } else { SMALL_GIB };
    let amd64_only_8 =
        |j: &Job| j.arch_pinned && j.arch == Arch::Amd64 && j.gib >= if halve { 4 } else { 8 };
    let mut big_waits = waits_of(&big);
    let mut small_waits = waits_of(&small);
    let mut amd_waits = waits_of(&amd64_only_8);
    let mut bench_waits = waits_of(&|j| j.bench);
    let finished = counted.iter().filter(|j| done(j)).count() as f64 / window;
    let big_expired = counted
        .iter()
        .filter(|j| big(j) && j.expired.is_some())
        .count();
    let late_pinned = jobs
        .iter()
        .filter(|j| match (j.promise, j.start) {
            (Some(p), Some(s)) => s > p,
            (Some(p), None) => j.expired.unwrap_or(HORIZON) > p,
            _ => false,
        })
        .count();
    let amd_expired = counted
        .iter()
        .filter(|j| amd64_only_8(j) && j.expired.is_some())
        .count();
    let expired_detail: Vec<String> = counted
        .iter()
        .filter(|j| j.expired.is_some())
        .map(|j| {
            format!(
                "{}s/{}GiB/{}cpu/{:?}/bench={}/promise={:?}",
                j.arrive, j.gib, j.cpu, j.arch, j.bench, j.promise
            )
        })
        .collect();
    let late_max = jobs
        .iter()
        .filter_map(|j| Some(j.start? as i64 - j.promise? as i64))
        .max()
        .unwrap_or(0);
    let big_max = big_waits.iter().cloned().fold(0.0, f64::max);
    let big_p50 = percentile(&mut big_waits, 0.5);
    let big_p95 = percentile(&mut big_waits, 0.95);
    let small_p50 = percentile(&mut small_waits, 0.5);
    let line = format!(
        "{label} seed={seed} finished_per_hour={finished:.1} big_n={} big_expired={big_expired} big_wait_p50={:.1}m big_wait_p95={:.1}m big_wait_max={:.0}s small_n={} small_wait_p50={:.1}m small_wait_p95={:.1}m amd64_only_8_n={} amd64_only_8_wait_p50={:.1}m amd64_only_8_wait_p95={:.1}m amd64_only_8_wait_max={:.0}s amd64_only_8_expired={amd_expired} bench_n={} bench_wait_max={:.1}m late_pinned={late_pinned} late_max={late_max}s expired_jobs=[{}]",
        big_waits.len(),
        big_p50 / 60.0,
        big_p95 / 60.0,
        big_max,
        small_waits.len(),
        small_p50 / 60.0,
        percentile(&mut small_waits, 0.95) / 60.0,
        amd_waits.len(),
        percentile(&mut amd_waits, 0.5) / 60.0,
        percentile(&mut amd_waits, 0.95) / 60.0,
        amd_waits.iter().cloned().fold(0.0, f64::max),
        bench_waits.len(),
        percentile(&mut bench_waits, 1.0) / 60.0,
        expired_detail.join(" "),
    );
    Row {
        seed,
        finished_per_hour: finished,
        big_expired,
        big_wait_p95: big_p95,
        big_wait_max: big_max,
        small_wait_p50: small_p50,
        late_pinned,
        line,
    }
}

fn sweep(label: &'static str, fleet_table: &'static str, halve: bool, per_hour: f64) -> Vec<Row> {
    let runs: Vec<_> = SEEDS
        .iter()
        .map(|&seed| {
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(simulate(label, seed, fleet_table, halve, per_hour))
            })
        })
        .collect();
    let rows: Vec<Row> = runs.into_iter().map(|run| run.join().unwrap()).collect();
    for row in &rows {
        println!("{}", row.line);
    }
    rows
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_with_pins_off_980() {
    sweep("mix pins=off", OFF, false, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_on_the_code_as_it_is_today_980() {
    sweep("mix today", "", false, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_with_the_pin_after_half_an_hour_980() {
    sweep("mix pin_after=1800", HALF_HOUR, false, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_with_the_pin_after_two_hours_980() {
    sweep("mix pin_after=7200", TWO_HOURS, false, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_with_every_request_halved_and_pins_off_980() {
    sweep("mix halved pins=off", OFF, true, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_overloaded_live_mix_with_the_default_pin_980() {
    sweep("mix pin_after=3600", HOUR, false, PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn a_lighter_live_mix_on_the_code_as_it_is_today_980() {
    sweep("light today", "", false, LIGHTER_PER_HOUR);
}

#[test]
#[ignore = "slow simulation, run with --ignored"]
fn the_live_mix_with_the_default_pin_holds_against_pins_off_980() {
    let off = sweep("light pins=off", OFF, false, LIGHTER_PER_HOUR);
    let pinned = sweep("light pin_after=3600", HOUR, false, LIGHTER_PER_HOUR);
    let mean =
        |rows: &[Row]| rows.iter().map(|r| r.finished_per_hour).sum::<f64>() / rows.len() as f64;
    assert!(
        mean(&pinned) >= 0.97 * mean(&off),
        "mean finished per hour {:.1} against {:.1} with pins off",
        mean(&pinned),
        mean(&off)
    );
    for (on, base) in pinned.iter().zip(&off) {
        let seed = on.seed;
        assert_eq!(on.late_pinned, 0, "seed {seed}: {}", on.line);
        assert_eq!(on.big_expired, 0, "seed {seed}: {}", on.line);
        assert!(on.big_wait_max <= 9180.0, "seed {seed}: {}", on.line);
        assert!(
            on.big_wait_p95 <= 1.10 * base.big_wait_p95,
            "seed {seed}: {}",
            on.line
        );
        assert!(
            on.small_wait_p50 <= base.small_wait_p50 + 300.0,
            "seed {seed}: {}",
            on.line
        );
        assert!(
            on.finished_per_hour >= 0.95 * base.finished_per_hour,
            "seed {seed}: {}",
            on.line
        );
    }
}
