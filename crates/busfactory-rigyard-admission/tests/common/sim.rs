use std::collections::BTreeMap;

use busfactory_rigyard_admission::model::{
    Fairness, Limits, ProbeResult, Request, Submission, Tick, Who,
};
use busfactory_rigyard_journal::schema::Priority;
use sha2::{Digest, Sha256};

use super::{jid, probe, rig, CPU, GIB};

#[derive(Clone, Debug)]
pub enum Start {
    At(Tick),
    After(u128),
}

#[derive(Clone, Debug)]
pub struct SimJob {
    pub id: u128,
    pub name: String,
    pub who: Who,
    pub priority: Priority,
    pub ticks: u64,
    pub cpu: u64,
    pub mem: u64,
    pub start: Start,
}

pub struct Spec {
    pub jobs: Vec<SimJob>,
    pub slots: u32,
    pub lower: Option<(usize, u32)>,
    pub fairness: Fairness,
    pub horizon: Tick,
    pub host_cpu: u64,
    pub host_mem: u64,
}

impl Spec {
    pub fn new(jobs: Vec<SimJob>, slots: u32) -> Self {
        Self {
            jobs,
            slots,
            lower: None,
            fairness: Fairness::default(),
            horizon: 5000,
            host_cpu: 8 * CPU,
            host_mem: 16 * GIB,
        }
    }
}

#[derive(Default)]
pub struct Outcome {
    pub submit_order: Vec<u128>,
    pub submitted: BTreeMap<u128, Tick>,
    pub started: BTreeMap<u128, Tick>,
    pub ended: BTreeMap<u128, Tick>,
    pub start_order: Vec<u128>,
    pub log: Vec<String>,
    pub makespan: Tick,
    pub max_running: u32,
    pub starts_over_limit: u32,
    pub resource_violations: u32,
    pub problems: Vec<String>,
    pub in_use_at_rest: u32,
    pub refused: usize,
}

pub fn run(spec: &Spec) -> Outcome {
    let mut rig = rig();
    rig.ledger.set_fairness(&spec.fairness).unwrap();
    let mut first = probe("h", 0);
    first.nano_cpus = spec.host_cpu;
    first.memory_bytes = spec.host_mem;
    rig.ledger
        .record_probe("h", &ProbeResult::Reported(first), 0)
        .unwrap();
    let limits_for = |slots| Limits {
        slots,
        headroom_nano_cpus: 0,
        headroom_memory_bytes: 0,
        max_probe_age: 60,
    };
    rig.ledger
        .set_limits("h", &limits_for(spec.slots), 0)
        .unwrap();

    let jobs: BTreeMap<u128, &SimJob> = spec.jobs.iter().map(|j| (j.id, j)).collect();
    let mut out = Outcome::default();
    let mut running: Vec<(Tick, u128, String)> = Vec::new();
    let mut limit = spec.slots;
    let mut lowered = false;
    let mut done = 0usize;

    let submit = |rig: &mut super::Rig, out: &mut Outcome, job: &SimJob, now: Tick| {
        let status = rig
            .ledger
            .submit(
                &Submission {
                    job_id: jid(job.id),
                    attempt: 1,
                    who: job.who.clone(),
                    priority: job.priority,
                    request: Request {
                        nano_cpus: job.cpu,
                        memory_bytes: job.mem,
                        slots: 1,
                        gpus: 0,
                        devices: Vec::new(),
                        requires: Vec::new(),
                        host: None,
                    },
                },
                now,
            )
            .unwrap();
        out.submit_order.push(job.id);
        out.submitted.insert(job.id, now);
        out.log.push(format!("tick {now} submit {}", job.name));
        if matches!(
            status,
            busfactory_rigyard_admission::model::Status::Refused(_)
        ) {
            out.refused += 1;
        }
    };

    for now in 0..=spec.horizon {
        let mut ending: Vec<(Tick, u128, String)> =
            running.iter().filter(|r| r.0 == now).cloned().collect();
        ending.sort_by_key(|r| r.1);
        for (_, id, rid) in ending {
            rig.ledger.release(&rid, now).unwrap();
            running.retain(|r| r.1 != id);
            done += 1;
            out.ended.insert(id, now);
            out.log
                .push(format!("tick {now} release {}", jobs[&id].name));
            for next in spec
                .jobs
                .iter()
                .filter(|j| matches!(j.start, Start::After(p) if p == id))
            {
                submit(&mut rig, &mut out, next, now);
            }
        }
        if let Some((after, to)) = spec.lower {
            if !lowered && done >= after {
                lowered = true;
                limit = to;
                rig.ledger.set_limits("h", &limits_for(to), now).unwrap();
                out.log
                    .push(format!("tick {now} limit {to} running={}", running.len()));
            }
        }
        for job in spec
            .jobs
            .iter()
            .filter(|j| matches!(j.start, Start::At(t) if t == now))
        {
            submit(&mut rig, &mut out, job, now);
        }
        let mut fresh = probe("h", now);
        fresh.nano_cpus = spec.host_cpu;
        fresh.memory_bytes = spec.host_mem;
        rig.ledger
            .record_probe("h", &ProbeResult::Reported(fresh), now)
            .unwrap();
        for a in rig.ledger.admit(now).unwrap() {
            let id = a.job_id.as_u128() - jid(0).as_u128();
            let job = jobs[&id];
            running.push((now + job.ticks, id, a.reservation_id.clone()));
            out.started.insert(id, now);
            out.start_order.push(id);
            let n = u32::try_from(running.len()).unwrap();
            out.max_running = out.max_running.max(n);
            if n > limit {
                out.starts_over_limit += 1;
            }
            let cpu: u64 = running.iter().map(|r| jobs[&r.1].cpu).sum();
            let mem: u64 = running.iter().map(|r| jobs[&r.1].mem).sum();
            if cpu > spec.host_cpu || mem > spec.host_mem {
                out.resource_violations += 1;
            }
            out.log.push(format!(
                "tick {now} admit {} project={} running={n} limit={limit}",
                job.name, job.who.project
            ));
        }
        if out.ended.len() + out.refused == spec.jobs.len() {
            out.makespan = now;
            break;
        }
        out.makespan = now;
    }
    out.problems = rig.ledger.check().unwrap();
    out.in_use_at_rest = rig.ledger.hosts(out.makespan).unwrap()[0].slots_in_use;
    out
}

pub fn print(title: &str, out: &Outcome) {
    println!("=== sim {title} begin ===");
    for line in &out.log {
        println!("{line}");
    }
    println!(
        "=== sim {title} end: makespan={} max_running={} starts_over_limit={} resource_violations={} started={} ended={} ===",
        out.makespan,
        out.max_running,
        out.starts_over_limit,
        out.resource_violations,
        out.started.len(),
        out.ended.len()
    );
}

pub fn bound_for(spec: &Spec, out: &Outcome, id: u128) -> (u64, u64) {
    let longest = spec.jobs.iter().map(|j| j.ticks).max().unwrap_or(0);
    let aging = spec.fairness.aging_ticks;
    let submitted = out.submitted[&id];
    let position = out.submit_order.iter().position(|j| *j == id).unwrap();
    let ahead = out.submit_order[..position]
        .iter()
        .filter(|other| {
            out.started
                .get(*other)
                .map_or(true, |&s| s >= submitted + aging)
        })
        .count() as u64;
    let waited = out.started.get(&id).map_or(u64::MAX, |s| s - submitted);
    (waited, aging.saturating_add((ahead + 1) * longest))
}

pub fn bound_violations(spec: &Spec, out: &Outcome) -> Vec<String> {
    out.submit_order
        .iter()
        .filter_map(|&id| {
            let (waited, bound) = bound_for(spec, out, id);
            (waited > bound).then(|| format!("job {id} waited {waited} ticks, bound {bound}"))
        })
        .collect()
}

pub fn waits_by_project(spec: &Spec, out: &Outcome) -> String {
    let mut worst: BTreeMap<&str, u64> = BTreeMap::new();
    for job in &spec.jobs {
        if let Some(started) = out.started.get(&job.id) {
            let w = started - out.submitted[&job.id];
            let e = worst.entry(job.who.project.as_str()).or_default();
            *e = (*e).max(w);
        }
    }
    worst
        .iter()
        .map(|(p, w)| format!("{p}={w}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn trace_20() -> Vec<SimJob> {
    let mut state: u64 = 20_261_228;
    let mut jobs = Vec::new();
    for n in 0..20u128 {
        let (project, choices, mem) = if n % 2 == 0 {
            ("A", [2u64, 3, 4], GIB)
        } else {
            ("B", [6u64, 9, 12], 3 * GIB)
        };
        for k in 0..3u128 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let ticks = choices[usize::try_from((state >> 33) % 3).unwrap()];
            let id = n * 3 + k + 1;
            jobs.push(SimJob {
                id,
                name: format!("c{:02}-{}", n + 1, k + 1),
                who: Who {
                    project: project.into(),
                    principal: format!("c{:02}", n + 1),
                    agent: String::new(),
                },
                priority: Priority::Normal,
                ticks,
                cpu: CPU,
                mem,
                start: if k == 0 {
                    Start::At(0)
                } else {
                    Start::After(id - 1)
                },
            });
        }
    }
    jobs
}

pub fn trace_digest(jobs: &[SimJob]) -> String {
    let text: String = jobs
        .iter()
        .map(|j| format!("{},{},{},{}\n", j.name, j.who.project, j.ticks, j.mem >> 20))
        .collect();
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
