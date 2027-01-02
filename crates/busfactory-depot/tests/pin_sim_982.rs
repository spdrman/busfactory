#[path = "common/pin_fleet_978.rs"]
mod rig;

use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{fleet, request, Fleet};

const STEP: u64 = 30;
const HORIZON: u64 = 4 * 3600;
const BIG_EVERY: u64 = 2400;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Job {
    arrive: u64,
    cpu: u64,
    run: u64,
    estimate: Option<u64>,
    big: bool,
    id: Option<TicketId>,
    number: u32,
    started: Option<u64>,
    done: bool,
}

struct Outcome {
    finished_per_hour: f64,
    late_pinned: usize,
    stops_per_hour: f64,
    wasted_cpu_share: f64,
}

fn jobs(seed: u64, under_declared: f64) -> Vec<Job> {
    let mut rng = Rng(seed | 1);
    let mut all = Vec::new();
    let mut t = 0.0;
    while t < HORIZON as f64 {
        t += 20.0 + rng.next() * 100.0;
        let run = 60 + (rng.next() * 540.0) as u64;
        let declared = if rng.next() < under_declared {
            (run / 3).max(5)
        } else {
            run + 30
        };
        all.push(Job {
            arrive: t as u64,
            cpu: [1, 2, 4][(rng.next() * 3.0) as usize],
            run,
            estimate: Some(declared),
            big: false,
            id: None,
            number: 0,
            started: None,
            done: false,
        });
    }
    let mut at = 1200;
    while at < HORIZON {
        all.push(Job {
            arrive: at,
            cpu: 16,
            run: 600,
            estimate: None,
            big: true,
            id: None,
            number: 0,
            started: None,
            done: false,
        });
        at += BIG_EVERY;
    }
    all.sort_by_key(|j| j.arrive);
    all
}

async fn simulate(seed: u64, under_declared: f64, boarding: bool) -> Outcome {
    let extra = format!("[fleet]\nestimate_boarding = {boarding}\n");
    let fleet: Fleet = fleet(&[("mars", Arch::Amd64, 16)], &extra).await;
    let mut jobs = jobs(seed, under_declared);
    let mut now = 0;
    let mut wasted = 0.0;
    let mut used = 0.0;
    let mut finished = 0;
    while now < HORIZON + 3600 {
        for job in jobs
            .iter_mut()
            .filter(|j| j.id.is_none() && j.arrive <= now)
        {
            let mut wanted = request(
                &format!("j{}-{}", job.arrive, job.cpu),
                Arch::Amd64,
                job.cpu,
                1800,
            );
            if let Some(e) = job.estimate {
                wanted["estimate_seconds"] = e.into();
            }
            wanted["idempotency_key"] = format!("k{}-{}-{}", job.arrive, job.cpu, job.big).into();
            job.id = Some(fleet.send(wanted));
        }
        fleet.tick().await;
        for job in jobs.iter_mut().filter(|j| j.id.is_some() && !j.done) {
            let id = job.id.unwrap();
            let status = fleet.status(id);
            let running = matches!(
                status.state,
                PassengerState::Running | PassengerState::Starting
            );
            if running && job.started.is_none() {
                job.started = Some(now);
                job.number = status.trip.number;
            }
            if job.started.is_some() && status.trip.number != job.number {
                let ran = now - job.started.unwrap();
                wasted += (ran * job.cpu) as f64;
                used += (ran * job.cpu) as f64;
                job.started = None;
                job.number = 0;
            }
            if let Some(start) = job.started {
                if now >= start + job.run {
                    fleet
                        .backend
                        .finish(&service_name("local", id, status.trip.number), 0);
                    used += (job.run * job.cpu) as f64;
                    job.done = true;
                    finished += 1;
                }
            }
        }
        fleet.advance_seconds(STEP);
        now += STEP;
    }
    let promised: std::collections::HashMap<String, i64> = fleet
        .audited("pin_set")
        .into_iter()
        .filter_map(|d| {
            Some((
                d["passenger"].as_str()?.to_string(),
                d["start_at_ms"].as_i64()?,
            ))
        })
        .collect();
    let late_pinned = jobs
        .iter()
        .filter(|j| j.big && j.started.is_some())
        .filter(|j| {
            let at = 1_000_000_000 + (j.started.unwrap() as i64) * 1000;
            promised
                .get(&j.id.unwrap().to_string())
                .is_some_and(|start| at > start + 120_000)
        })
        .count();
    let hours = (HORIZON + 3600) as f64 / 3600.0;
    println!(
        "seed={seed} boarding={boarding} finished_per_hour={:.1} late_pinned={late_pinned} stops_per_hour={:.2} wasted_cpu_share={:.4}",
        finished as f64 / hours,
        fleet.audited("pin_stop").len() as f64 / hours,
        wasted / used.max(1.0)
    );
    Outcome {
        finished_per_hour: finished as f64 / hours,
        late_pinned,
        stops_per_hour: fleet.audited("pin_stop").len() as f64 / hours,
        wasted_cpu_share: wasted / used.max(1.0),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn under_declarers_cost_no_late_pinned_start_and_no_throughput_982() {
    for seed in [3, 11] {
        let on = simulate(seed, 0.3, true).await;
        let off = simulate(seed, 0.3, false).await;
        assert_eq!(on.late_pinned, 0, "seed {seed}");
        assert!(
            on.finished_per_hour >= off.finished_per_hour,
            "seed {seed}: {} against {}",
            on.finished_per_hour,
            off.finished_per_hour
        );
        assert!(
            on.wasted_cpu_share <= 0.02,
            "seed {seed}: {}",
            on.wasted_cpu_share
        );
        assert!(
            on.stops_per_hour > 0.0,
            "seed {seed}: the under-declarers are stopped"
        );
        assert_eq!(off.stops_per_hour, 0.0);
    }
}
