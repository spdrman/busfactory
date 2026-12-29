mod common;

use std::collections::{BTreeMap, BTreeSet};

use busfactory_rigyard_admission::model::{
    Fairness, Limits, ProbeResult, Request, Status, Submission,
};
use busfactory_rigyard_journal::schema::Priority;
use common::*;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

const SEEDS: [u64; 24] = [
    1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597, 2584, 4181, 6765, 10946,
    17711, 28657, 46368, 20_261_228,
];

fn random_submission(rng: &mut Rng, n: u128) -> Submission {
    let impossible = rng.below(20) == 0;
    let mut request = Request {
        nano_cpus: (1 + rng.below(4)) * CPU / if rng.below(4) == 0 { 2 } else { 1 },
        memory_bytes: if impossible {
            40 * GIB
        } else {
            (1 + rng.below(6)) * GIB
        },
        slots: if rng.below(10) == 0 { 2 } else { 1 },
        gpus: 0,
        devices: Vec::new(),
        requires: Vec::new(),
        host: match rng.below(4) {
            0 => Some("a1".into()),
            1 => Some("a2".into()),
            2 => Some("b".into()),
            _ => None,
        },
    };
    if rng.below(8) == 0 {
        request.devices = vec!["gpu0".into()];
    }
    if rng.below(8) == 0 {
        request.requires = vec!["fast".into()];
    }
    if rng.below(10) == 0 {
        request.gpus = 1;
    }
    Submission {
        job_id: jid(n),
        attempt: 1,
        who: who(
            &format!("p{}", rng.below(3)),
            &format!("u{}", rng.below(3)),
            &format!("a{}", rng.below(2)),
        ),
        priority: match rng.below(3) {
            0 => Priority::Low,
            1 => Priority::Normal,
            _ => Priority::High,
        },
        request,
    }
}

fn setup(rig: &mut Rig) {
    let mut m1 = probe("m1", 0);
    m1.gpus = 1;
    m1.devices = vec!["gpu0".into()];
    m1.labels = vec!["fast".into()];
    let mut m2 = probe("m2", 0);
    m2.nano_cpus = 4 * CPU;
    m2.memory_bytes = 8 * GIB;
    for (alias, p) in [("a1", m1.clone()), ("a2", m1), ("b", m2)] {
        rig.ledger
            .record_probe(alias, &ProbeResult::Reported(p), 0)
            .unwrap();
    }
    for alias in ["a1", "b"] {
        rig.ledger
            .set_limits(
                alias,
                &Limits {
                    slots: 3,
                    headroom_nano_cpus: 0,
                    headroom_memory_bytes: GIB,
                    max_probe_age: 40,
                },
                0,
            )
            .unwrap();
    }
    rig.ledger
        .set_fairness(&Fairness {
            aging_ticks: 15,
            ..Fairness::default()
        })
        .unwrap();
}

fn queued_ids(rig: &Rig, all: &[u128], now: u64) -> Vec<u128> {
    all.iter()
        .copied()
        .filter(|n| {
            matches!(
                rig.ledger.status(jid(*n), 1, now).unwrap(),
                Status::Queued(_) | Status::Ready
            )
        })
        .collect()
}

fn run_seed(seed: u64) -> (usize, usize, usize) {
    let mut rig = rig();
    let mut rng = Rng(seed);
    setup(&mut rig);
    let caps = BTreeMap::from([
        ("m1".to_owned(), (8 * CPU, 16 * GIB)),
        ("m2".to_owned(), (4 * CPU, 8 * GIB)),
    ]);
    let mut sent: BTreeMap<u128, Submission> = BTreeMap::new();
    let mut now = 0u64;
    let (mut admitted, mut refused) = (0usize, 0usize);

    for step in 0..160u128 {
        now += rng.below(3);
        match rng.below(12) {
            0..=3 => {
                let s = random_submission(&mut rng, step + 1);
                if let Status::Refused(_) = rig.ledger.submit(&s, now).unwrap() {
                    refused += 1;
                }
                sent.insert(step + 1, s);
            }
            4 | 5 => {
                let ids: Vec<u128> = sent.keys().copied().collect();
                let ready: BTreeSet<u128> = ids
                    .iter()
                    .copied()
                    .filter(|n| rig.ledger.status(jid(*n), 1, now).unwrap() == Status::Ready)
                    .collect();
                let got: BTreeSet<u128> = rig
                    .ledger
                    .admit(now)
                    .unwrap()
                    .iter()
                    .map(|a| a.job_id.as_u128() - jid(0).as_u128())
                    .collect();
                assert_eq!(
                    ready, got,
                    "seed {seed} step {step}: status said what admit then did"
                );
                admitted += got.len();
            }
            6 | 7 => {
                let active = rig.ledger.active().unwrap();
                if !active.is_empty() {
                    let pick = &active[usize::try_from(rng.below(active.len() as u64)).unwrap()];
                    assert!(rig.ledger.release(&pick.reservation_id, now).unwrap());
                }
            }
            8 => {
                let alias = ["a1", "a2", "b"][usize::try_from(rng.below(3)).unwrap()];
                rig.ledger
                    .set_limits(
                        alias,
                        &Limits {
                            slots: u32::try_from(rng.below(5)).unwrap(),
                            headroom_nano_cpus: rng.below(2) * CPU,
                            headroom_memory_bytes: rng.below(4) * GIB,
                            max_probe_age: 40,
                        },
                        now,
                    )
                    .unwrap();
            }
            9 => {
                let (alias, machine, cpu, mem) =
                    [("a1", "m1", 8, 16), ("a2", "m1", 8, 16), ("b", "m2", 4, 8)]
                        [usize::try_from(rng.below(3)).unwrap()];
                let result = match rng.below(3) {
                    0 => ProbeResult::Failed {
                        reason: "timeout".into(),
                    },
                    1 => {
                        let mut p = probe(machine, now.saturating_sub(rng.below(6)));
                        p.nano_cpus = cpu * CPU;
                        p.memory_bytes = mem * GIB;
                        if machine == "m1" {
                            p.gpus = 1;
                            p.devices = vec!["gpu0".into()];
                            p.labels = vec!["fast".into()];
                        }
                        ProbeResult::Reported(p)
                    }
                    _ => ProbeResult::Reported({
                        let mut p = probe(machine, now);
                        p.nano_cpus = cpu * CPU;
                        p.memory_bytes = mem * GIB;
                        if machine == "m1" {
                            p.gpus = 1;
                            p.devices = vec!["gpu0".into()];
                            p.labels = vec!["fast".into()];
                        }
                        p
                    }),
                };
                rig.ledger.record_probe(alias, &result, now).unwrap();
            }
            10 => {
                let ids: Vec<u128> = sent.keys().copied().collect();
                let queued = queued_ids(&rig, &ids, now);
                if !queued.is_empty() {
                    let n = queued[usize::try_from(rng.below(queued.len() as u64)).unwrap()];
                    rig.ledger.cancel(jid(n), 1, now).unwrap();
                }
            }
            _ => {
                for (alias, machine, cpu, mem) in [("a1", "m1", 8, 16), ("b", "m2", 4, 8)] {
                    let mut p = probe(machine, now);
                    p.nano_cpus = cpu * CPU;
                    p.memory_bytes = mem * GIB;
                    if machine == "m1" {
                        p.gpus = 1;
                        p.devices = vec!["gpu0".into()];
                        p.labels = vec!["fast".into()];
                    }
                    rig.ledger
                        .record_probe(alias, &ProbeResult::Reported(p), now)
                        .unwrap();
                }
            }
        }

        let problems = rig.ledger.check().unwrap();
        assert!(problems.is_empty(), "seed {seed} step {step}: {problems:?}");
        let active = rig.ledger.active().unwrap();
        let mut held: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        let mut devices: BTreeSet<(String, String)> = BTreeSet::new();
        for a in &active {
            let request = &sent[&(a.job_id.as_u128() - jid(0).as_u128())].request;
            let e = held.entry(a.host_id.clone()).or_default();
            e.0 += request.nano_cpus;
            e.1 += request.memory_bytes;
            for d in &request.devices {
                assert!(
                    devices.insert((a.host_id.clone(), d.clone())),
                    "seed {seed} step {step}: device {d} held twice"
                );
            }
        }
        for (host, (cpu, mem)) in &held {
            assert!(
                *cpu <= caps[host].0 && *mem <= caps[host].1,
                "seed {seed} step {step}: over capacity"
            );
        }
        let in_view: BTreeSet<(String, String)> = rig
            .ledger
            .hosts(now)
            .unwrap()
            .iter()
            .flat_map(|h| {
                h.devices_held
                    .iter()
                    .map(|d| (h.host_id.clone(), d.0.clone()))
            })
            .collect();
        assert_eq!(in_view, devices);
    }

    assert_eq!(
        replay(&rig.ledger.events().unwrap(), &caps),
        Vec::<String>::new(),
        "seed {seed}"
    );

    now += 1;
    for alias in ["a1", "b"] {
        rig.ledger
            .set_limits(
                alias,
                &Limits {
                    slots: 4,
                    headroom_nano_cpus: 0,
                    headroom_memory_bytes: 0,
                    max_probe_age: 1_000_000,
                },
                now,
            )
            .unwrap();
    }
    let ids: Vec<u128> = sent.keys().copied().collect();
    for _ in 0..400 {
        now += 1;
        for (alias, machine, cpu, mem) in [("a1", "m1", 8, 16), ("b", "m2", 4, 8)] {
            let mut p = probe(machine, now);
            p.nano_cpus = cpu * CPU;
            p.memory_bytes = mem * GIB;
            if machine == "m1" {
                p.gpus = 1;
                p.devices = vec!["gpu0".into()];
                p.labels = vec!["fast".into()];
            }
            rig.ledger
                .record_probe(alias, &ProbeResult::Reported(p), now)
                .unwrap();
        }
        for a in rig.ledger.active().unwrap() {
            rig.ledger.release(&a.reservation_id, now).unwrap();
        }
        let got = rig.ledger.admit(now).unwrap();
        if got.is_empty() && queued_ids(&rig, &ids, now).is_empty() {
            break;
        }
    }
    for a in rig.ledger.active().unwrap() {
        rig.ledger.release(&a.reservation_id, now).unwrap();
    }
    for n in &ids {
        let status = rig.ledger.status(jid(*n), 1, now).unwrap();
        assert!(
            matches!(
                status,
                Status::Released | Status::Refused(_) | Status::Cancelled
            ),
            "seed {seed}: job {n} ended as {status:?}"
        );
    }
    for h in rig.ledger.hosts(now).unwrap() {
        assert_eq!(h.slots_in_use, 0, "seed {seed}");
        assert!(h.devices_held.is_empty());
        assert_eq!(h.gpus_free, h.gpus);
    }
    assert!(rig.ledger.check().unwrap().is_empty());
    (ids.len(), admitted, refused)
}

#[test]
fn random_operations_never_break_the_ledger_and_everything_is_released_857() {
    let mut totals = (0, 0, 0);
    for seed in SEEDS {
        let (submitted, admitted, refused) = run_seed(seed);
        println!("seed {seed}: submitted {submitted}, admitted during the run {admitted}, refused {refused}");
        totals.0 += submitted;
        totals.1 += admitted;
        totals.2 += refused;
    }
    println!(
        "seeds {}: submitted {}, admitted {}, refused {}",
        SEEDS.len(),
        totals.0,
        totals.1,
        totals.2
    );
    assert!(
        totals.1 > 100,
        "the run must exercise admission: {totals:?}"
    );
    assert!(totals.2 > 0, "the run must exercise refusal");
}

#[test]
fn the_same_operations_give_the_same_ledger_857() {
    let first = run_seed(46368);
    let second = run_seed(46368);
    assert_eq!(first, second);
}

fn random_trace_spec(seed: u64) -> sim::Spec {
    let mut rng = Rng(seed);
    let mut jobs = Vec::new();
    for n in 0..40u128 {
        jobs.push(sim::SimJob {
            id: n + 1,
            name: format!("j{n:02}"),
            who: who(
                &format!("p{}", rng.below(3)),
                &format!("u{}", rng.below(4)),
                &format!("a{}", rng.below(2)),
            ),
            priority: match rng.below(3) {
                0 => Priority::Low,
                1 => Priority::Normal,
                _ => Priority::High,
            },
            ticks: 1 + rng.below(12),
            cpu: (1 + rng.below(3)) * CPU,
            mem: (1 + rng.below(8)) * GIB,
            start: sim::Start::At(rng.below(60)),
        });
    }
    let mut spec = sim::Spec::new(jobs, u32::try_from(1 + rng.below(4)).unwrap());
    spec.fairness = Fairness {
        aging_ticks: 10 + rng.below(30),
        ..Fairness::default()
    };
    spec
}

#[test]
fn random_workloads_stay_inside_the_limit_and_inside_the_starvation_bound_857() {
    for seed in SEEDS {
        let spec = random_trace_spec(seed);
        let out = sim::run(&spec);
        assert_eq!(out.ended.len(), 40, "seed {seed}");
        assert_eq!(out.starts_over_limit, 0, "seed {seed}");
        assert_eq!(out.resource_violations, 0, "seed {seed}");
        assert!(out.problems.is_empty(), "seed {seed}: {:?}", out.problems);
        let late = sim::bound_violations(&spec, &out);
        assert!(late.is_empty(), "seed {seed}: {late:?}");
        let worst = out
            .started
            .iter()
            .map(|(id, s)| s - out.submitted[id])
            .max()
            .unwrap();
        println!(
            "seed {seed}: slots {} aging {} makespan {} longest wait {worst}",
            spec.slots, spec.fairness.aging_ticks, out.makespan
        );
    }
}
