#![allow(dead_code)]

pub mod sim;

use std::collections::BTreeMap;

use busfactory_rigyard_admission::model::{
    Admitted, Event, Limits, Probe, ProbeResult, Request, Status, Submission, Tick, Who,
};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::schema::Priority;
use tempfile::TempDir;
use uuid::Uuid;

pub const GIB: u64 = 1 << 30;
pub const CPU: u64 = 1_000_000_000;

pub fn jid(n: u128) -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n)
}

pub struct Rig {
    pub dir: TempDir,
    pub ledger: Ledger,
}

pub fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&dir.path().join("admission.sqlite")).unwrap();
    Rig { dir, ledger }
}

pub fn probe(machine: &str, taken: Tick) -> Probe {
    Probe {
        machine_id: machine.into(),
        taken,
        nano_cpus: 8 * CPU,
        memory_bytes: 16 * GIB,
        gpus: 0,
        devices: Vec::new(),
        labels: Vec::new(),
    }
}

pub fn limits(slots: u32) -> Limits {
    Limits {
        slots,
        headroom_nano_cpus: 0,
        headroom_memory_bytes: 0,
        max_probe_age: 60,
    }
}

pub fn host_ready(rig: &mut Rig, alias: &str, machine: &str, slots: u32) {
    rig.ledger
        .record_probe(alias, &ProbeResult::Reported(probe(machine, 0)), 0)
        .unwrap();
    rig.ledger.set_limits(alias, &limits(slots), 0).unwrap();
}

pub fn who(project: &str, principal: &str, agent: &str) -> Who {
    Who {
        project: project.into(),
        principal: principal.into(),
        agent: agent.into(),
    }
}

pub fn want(n: u128, project: &str, cpu: u64, mem: u64) -> Submission {
    Submission {
        job_id: jid(n),
        attempt: 1,
        who: who(project, "u", "a"),
        priority: Priority::Normal,
        request: Request {
            nano_cpus: cpu,
            memory_bytes: mem,
            slots: 1,
            gpus: 0,
            devices: Vec::new(),
            requires: Vec::new(),
            host: None,
        },
    }
}

pub fn small(n: u128, project: &str) -> Submission {
    want(n, project, CPU, GIB)
}

pub fn order_of(admitted: &[Admitted]) -> Vec<Uuid> {
    admitted.iter().map(|a| a.job_id).collect()
}

pub fn serve_one_at_a_time(rig: &mut Rig, now: Tick) -> Vec<Uuid> {
    let mut order = Vec::new();
    loop {
        let admitted = rig.ledger.admit(now).unwrap();
        if admitted.is_empty() {
            return order;
        }
        for a in &admitted {
            order.push(a.job_id);
            rig.ledger.release(&a.reservation_id, now).unwrap();
        }
    }
}

pub fn nums(order: &[Uuid]) -> Vec<u128> {
    order
        .iter()
        .map(|id| id.as_u128() - 0x0190_0000_0000_7000_8000_0000_0000_0000)
        .collect()
}

pub fn queued_code(rig: &Rig, n: u128, now: Tick) -> &'static str {
    match rig.ledger.status(jid(n), 1, now).unwrap() {
        Status::Queued(reason) => reason.code(),
        other => panic!("job {n} is not queued: {other:?}"),
    }
}

pub fn replay(events: &[Event], caps: &BTreeMap<String, (u64, u64)>) -> Vec<String> {
    let mut live: BTreeMap<String, (String, u64, u64, u64)> = BTreeMap::new();
    let mut problems = Vec::new();
    for e in events {
        match e.kind.as_str() {
            "ADMIT" => {
                let v: serde_json::Value = serde_json::from_str(&e.detail).unwrap();
                let host = v["host"].as_str().unwrap().to_owned();
                let slots = v["slots"].as_u64().unwrap();
                let cpu = v["nano_cpus"].as_u64().unwrap();
                let mem = v["memory_bytes"].as_u64().unwrap();
                let limit = v["limit_in_force"].as_u64().unwrap();
                let before = v["running_before"].as_u64().unwrap();
                let here = live.values().filter(|l| l.0 == host);
                let (s, c, m) = here.fold((0, 0, 0), |a, l| (a.0 + l.1, a.1 + l.2, a.2 + l.3));
                if s != before {
                    problems.push(format!(
                        "{}: running_before {before}, replay says {s}",
                        e.subject
                    ));
                }
                if before + slots > limit {
                    problems.push(format!(
                        "{}: started over the limit {limit} with {before} running",
                        e.subject
                    ));
                }
                let cap = caps[&host];
                if c + cpu > cap.0 || m + mem > cap.1 {
                    problems.push(format!("{}: over the host's capacity", e.subject));
                }
                live.insert(e.subject.clone(), (host, slots, cpu, mem));
            }
            "RELEASE" => {
                if live.remove(&e.subject).is_none() {
                    problems.push(format!("{}: released but not live", e.subject));
                }
            }
            _ => {}
        }
    }
    problems
}
