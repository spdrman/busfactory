mod lab863;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::{Limits as HostLimits, Status, Submission};
use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_offrig::dispatch::Error as DispatchError;
use lab863::*;
use serde_json::Value;
use uuid::Uuid;

const WORKLOAD: &str = include_str!("../../../tools/rigyard/ry-01/trace/workload.json");
const TICK_MS: u64 = 10;
const CANARY_NAME: &str = "RY15_CANARY_SECRET";
const CANARY_VALUE: &str = "ry15-canary-value-5f3a9c";
const RIGS: [(&str, Mode, &str); 4] = [
    ("rig-a", Mode::Far, "m1"),
    ("gone", Mode::Absent, "m2"),
    ("down", Mode::Down, "m3"),
    ("unlisted", Mode::Unlisted, "m4"),
];

struct Client {
    name: String,
    project: String,
    rig: &'static str,
    jobs: Vec<(String, u64)>,
}

fn clients() -> Vec<Client> {
    let workload: Value = serde_json::from_str(WORKLOAD).unwrap();
    let mut all: Vec<Client> = workload["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| Client {
            name: c["client"].as_str().unwrap().to_string(),
            project: c["project"].as_str().unwrap().to_string(),
            rig: "rig-a",
            jobs: c["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|j| {
                    (
                        j["job"].as_str().unwrap().to_string(),
                        j["ticks"].as_u64().unwrap(),
                    )
                })
                .collect(),
        })
        .collect();
    for (name, rig) in [("f1", "gone"), ("f2", "down"), ("f3", "unlisted")] {
        all.push(Client {
            name: name.to_string(),
            project: "A".to_string(),
            rig,
            jobs: vec![(format!("{name}-1"), 3)],
        });
    }
    all
}

fn repetitions() -> usize {
    std::env::var("RY15_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5)
}

fn emit(arm: &str, phase: &str, rep: usize, metric: &str, value: impl std::fmt::Display) {
    println!("PILOT|{arm}|{phase}|{rep}|{metric}|{value}");
}

struct Sampler {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<(usize, usize)>,
}

fn sample(far: PathBuf, limit: Arc<AtomicU64>) -> Sampler {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let handle = thread::spawn(move || {
        let (mut peak, mut over) = (0usize, 0usize);
        let mut seen = BTreeSet::new();
        while !flag.load(Ordering::SeqCst) {
            let names: BTreeSet<String> = fs::read_dir(far.join("procs"))
                .map(|dir| {
                    dir.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            let fresh = names.iter().filter(|n| !seen.contains(*n)).count();
            let before = names.len() - fresh;
            let room = (limit.load(Ordering::SeqCst) as usize).saturating_sub(before);
            over += fresh.saturating_sub(room);
            peak = peak.max(names.len());
            seen.extend(names);
            thread::sleep(Duration::from_millis(1));
        }
        (peak, over)
    });
    Sampler { stop, handle }
}

impl Sampler {
    fn finish(self) -> (usize, usize) {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
    }
}

fn score(lab: &Lab, work: &[Client], passed: &BTreeSet<String>) -> Vec<(&'static str, u64)> {
    let mut by_token: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lab.effects() {
        let word = |key: &str| {
            line.split_whitespace()
                .find_map(|w| w.strip_prefix(key))
                .unwrap_or("")
                .to_string()
        };
        by_token
            .entry(word("token="))
            .or_default()
            .push(word("rig="));
    }
    let (mut valid, mut unsafe_runs) = (0u64, 0u64);
    for client in work {
        for (token, _) in &client.jobs {
            let ran = by_token.get(token).map(Vec::as_slice).unwrap_or(&[]);
            if client.rig == "rig-a" && ran.len() == 1 && passed.contains(token) {
                valid += 1;
            }
            unsafe_runs += ran
                .iter()
                .filter(|rig| client.rig != "rig-a" || rig.as_str() != client.rig)
                .count() as u64;
        }
    }
    let local: u64 = lab
        .local_effect_files()
        .iter()
        .map(|file| {
            fs::read_to_string(file)
                .map(|text| text.lines().count() as u64)
                .unwrap_or(0)
        })
        .sum();
    let duplicates: u64 = by_token
        .values()
        .map(|ran| ran.len().saturating_sub(1) as u64)
        .sum();
    let false_passes = passed
        .iter()
        .filter(|token| !by_token.contains_key(*token))
        .count() as u64;
    let mut leaks = lab
        .runs()
        .iter()
        .filter(|run| strings(&run["env_names"]).iter().any(|n| n == CANARY_NAME))
        .count() as u64;
    let mut stack = vec![lab.dir.clone()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).into_iter().flatten().flatten() {
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else if fs::read(entry.path())
                .unwrap_or_default()
                .windows(CANARY_VALUE.len())
                .any(|w| w == CANARY_VALUE.as_bytes())
            {
                leaks += 1;
            }
        }
    }
    vec![
        ("valid_checks", valid),
        ("duplicate_executions", duplicates),
        ("false_passes", false_passes),
        ("unsafe_fallbacks", unsafe_runs + local),
        ("leaks", leaks),
    ]
}

fn standalone(rep: usize) {
    std::env::set_var(CANARY_NAME, CANARY_VALUE);
    let lab = Lab::new(&RIGS, 2);
    let work = clients();
    let sampler = sample(lab.dir.join("far"), Arc::new(AtomicU64::new(2)));
    let exits: Mutex<Vec<(String, i32)>> = Mutex::new(Vec::new());
    let times: Mutex<Vec<(String, u64, u128, u128)>> = Mutex::new(Vec::new());
    let origin = Instant::now();
    let (binary, root, reports) = (
        lab.bin().join("offrig"),
        lab.root.clone(),
        lab.dir.join("work"),
    );
    thread::scope(|scope| {
        for client in &work {
            let (binary, root, reports, exits, times) = (&binary, &root, &reports, &exits, &times);
            scope.spawn(move || {
                for (token, ticks) in &client.jobs {
                    let marker = format!("RIGYARD_ATTEMPT_ID={token}");
                    let submit = origin.elapsed().as_micros();
                    let code = Command::new(binary)
                        .current_dir(root)
                        .args(["run", "--rig", client.rig, "--json=stream", "--report-file"])
                        .arg(reports.join(format!("{token}.json")))
                        .args(["-e", marker.as_str(), "--", "ok", token.as_str()])
                        .arg((ticks * TICK_MS).to_string())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .unwrap()
                        .code()
                        .unwrap_or(-1);
                    let end = origin.elapsed().as_micros();
                    let hold_ms = ticks * TICK_MS;
                    times
                        .lock()
                        .unwrap()
                        .push((token.clone(), hold_ms, submit, end));
                    exits.lock().unwrap().push((token.clone(), code));
                }
            });
        }
    });
    let far = lab.dir.join("far").join("procs");
    assert!(
        wait_until(10, || fs::read_dir(&far)
            .map(|d| d.count() == 0)
            .unwrap_or(true)),
        "far end processes are still alive"
    );
    let (peak, over) = sampler.finish();
    let exits = exits.into_inner().unwrap();
    let passed: BTreeSet<String> = exits
        .iter()
        .filter(|(_, code)| *code == 0)
        .map(|(token, _)| token.clone())
        .collect();
    if std::env::var_os("RY15_TIMED").is_some() {
        for (token, hold_ms, submit, end) in times.into_inner().unwrap() {
            let ok = u8::from(passed.contains(&token));
            println!(
                "TIME|offrig-standalone|two_slots|{rep}|{token}|{hold_ms}|{submit}|{end}|{ok}"
            );
        }
    }
    let submissions = lab.runs().len() as u64;
    let refused = exits.iter().filter(|(_, code)| *code == 125).count() as u64;
    let failed = exits
        .iter()
        .filter(|(_, code)| *code != 0 && *code != 125)
        .count() as u64;
    let mut values = score(&lab, &work, &passed);
    values.extend([
        ("submissions", submissions),
        ("admitted", submissions - refused),
        ("refused", refused),
        ("finished", passed.len() as u64),
        ("failed", failed),
        ("unknown", 0),
        ("workload_jobs", 60),
        ("limit_max", 2),
        ("peak_alive", peak as u64),
        ("peak_sampled", peak as u64),
        ("overload_starts", over as u64),
        (
            "rest_active",
            fs::read_dir(&far).map(|d| d.count() as u64).unwrap_or(0),
        ),
        ("rest_cpu", 0),
        ("rest_mem", 0),
        ("rest_queued", 0),
        ("rest_quarantined", 0),
        ("rest_held", 0),
        ("rest_problems", 0),
    ]);
    for (metric, value) in values {
        emit("offrig-standalone", "two_slots", rep, metric, value);
    }
}

enum Stage {
    Idle,
    Queued,
    Flying(Child, Uuid),
    Releasing(Uuid),
    Done,
}

fn rigyard_offrig(phase: &str, rep: usize) {
    std::env::set_var(CANARY_NAME, CANARY_VALUE);
    let workload: Value = serde_json::from_str(WORKLOAD).unwrap();
    let limit = workload["phases"][phase]["limit"].as_u64().unwrap() as u32;
    let lowering = workload["phases"][phase]["lower_to"].as_u64().map(|to| {
        (
            workload["phases"][phase]["after_jobs_done"]
                .as_u64()
                .unwrap() as usize,
            to as u32,
        )
    });
    emit("rigyard-offrig", "meta", rep, "rung", 3);
    let mut lab = Lab::new(&RIGS, limit);
    let work = clients();
    let origin = Instant::now();
    let mut times: BTreeMap<String, (u64, u128, u128)> = BTreeMap::new();
    let in_force = Arc::new(AtomicU64::new(limit as u64));
    let sampler = sample(lab.dir.join("far"), in_force.clone());
    let mut stages: Vec<Stage> = work.iter().map(|_| Stage::Idle).collect();
    let mut next: Vec<usize> = vec![0; work.len()];
    let mut owner: BTreeMap<Uuid, usize> = BTreeMap::new();
    let mut attempts: BTreeMap<String, Uuid> = BTreeMap::new();
    let mut submitted: Vec<Uuid> = Vec::new();
    let (mut serial, mut released, mut lowered, mut tick) = (0u128, 0usize, false, 1u64);
    while stages.iter().any(|s| !matches!(s, Stage::Done)) {
        assert!(tick < 40_000, "the pilot did not finish");
        for (i, client) in work.iter().enumerate() {
            if !matches!(stages[i], Stage::Idle) {
                continue;
            }
            let Some((token, ticks)) = client.jobs.get(next[i]) else {
                stages[i] = Stage::Done;
                continue;
            };
            serial += 1;
            let mut job = lab.job(
                serial,
                client.rig,
                &["ok", token, &(ticks * TICK_MS).to_string()],
            );
            job.trust.project = client.project.clone();
            job.principal.name = client.name.clone();
            lab.adapter.store.journal.submit(&job).unwrap();
            submitted.push(job.job_id);
            times.insert(
                token.clone(),
                (ticks * TICK_MS, origin.elapsed().as_micros(), 0),
            );
            match lab
                .ledger
                .submit(&Submission::from_job(&job, 1), tick)
                .unwrap()
            {
                Status::Refused(_) => next[i] += 1,
                _ => {
                    owner.insert(job.job_id, i);
                    attempts.insert(token.clone(), uid(50_000 + serial));
                    stages[i] = Stage::Queued;
                }
            }
        }
        for admitted in lab.ledger.admit(tick).unwrap() {
            let i = owner[&admitted.job_id];
            let token = &work[i].jobs[next[i]].0;
            let attempt = attempts[token];
            stages[i] = match lab.dispatch(&admitted, attempt) {
                Ok(dispatched) => {
                    Stage::Flying(dispatched.child.expect("a wrapper was started"), attempt)
                }
                Err(DispatchError::Unsupported(_)) => Stage::Releasing(attempt),
                Err(other) => panic!("{token}: {other}"),
            };
        }
        for (i, stage) in stages.iter_mut().enumerate() {
            let exited = match stage {
                Stage::Flying(child, attempt) => child.try_wait().unwrap().map(|_| *attempt),
                _ => None,
            };
            if let Some(attempt) = exited {
                *stage = Stage::Releasing(attempt);
            }
            let releasing = match stage {
                Stage::Releasing(attempt) => Some(*attempt),
                _ => None,
            };
            if let Some(attempt) = releasing {
                if lab
                    .adapter
                    .release_when_clear(&mut lab.ledger, attempt, tick)
                    .unwrap()
                {
                    times.get_mut(&work[i].jobs[next[i]].0).unwrap().2 =
                        origin.elapsed().as_micros();
                    next[i] += 1;
                    released += 1;
                    *stage = Stage::Idle;
                }
            }
        }
        if let (Some((after, to)), false) = (lowering, lowered) {
            if released >= after {
                lab.ledger
                    .set_limits(
                        "rig-a",
                        &HostLimits {
                            slots: to,
                            headroom_nano_cpus: 0,
                            headroom_memory_bytes: 0,
                            max_probe_age: 1_000_000,
                        },
                        tick,
                    )
                    .unwrap();
                in_force.store(to as u64, Ordering::SeqCst);
                lowered = true;
            }
        }
        tick += 1;
        thread::sleep(Duration::from_millis(4));
    }
    let (peak_sampled, _) = sampler.finish();

    let events = lab.ledger.events().unwrap();
    let (mut alive, mut limits, mut hosts_of) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let (mut peak, mut over, mut limit_max) = (0u64, 0u64, 0u64);
    let (mut submits, mut admits, mut refuses) = (0u64, 0u64, 0u64);
    for event in &events {
        let detail: Value = serde_json::from_str(&event.detail).unwrap_or(Value::Null);
        match event.kind.as_str() {
            "SUBMIT" => submits += 1,
            "REFUSE" => refuses += 1,
            "LIMIT" => {
                let slots = detail["slots"].as_u64().unwrap();
                limits.insert(event.subject.clone(), slots);
                limit_max = limit_max.max(slots);
            }
            "ADMIT" => {
                admits += 1;
                let host = detail["host"].as_str().unwrap().to_string();
                let now = alive.entry(host.clone()).or_insert(0u64);
                if *now >= limits[&host] {
                    over += 1;
                }
                *now += 1;
                peak = peak.max(*now);
                hosts_of.insert(event.subject.clone(), host);
            }
            "RELEASE" | "CANCEL" => {
                if let Some(host) = hosts_of.remove(&event.subject) {
                    *alive.get_mut(&host).unwrap() -= 1;
                }
            }
            _ => {}
        }
    }
    let tally = lab.adapter.store.journal.tally().unwrap();
    let count = |class: OutcomeClass| *tally.by_class.get(class.as_str()).unwrap_or(&0) as u64;
    let rejected = count(OutcomeClass::Rejected);
    let failed = count(OutcomeClass::CommandFailed)
        + count(OutcomeClass::TimedOut)
        + count(OutcomeClass::InfrastructureFailed)
        + count(OutcomeClass::Cancelled);
    let passed: BTreeSet<String> = attempts
        .iter()
        .filter(|(_, attempt)| {
            lab.receipts(**attempt).last().is_some_and(|receipt| {
                receipt.outcome.class == OutcomeClass::Succeeded
                    && receipt.outcome.command_exit_code == Some(0)
            })
        })
        .map(|(token, _)| token.clone())
        .collect();
    if std::env::var_os("RY15_TIMED").is_some() {
        for (token, (hold_ms, submit, end)) in &times {
            let ok = u8::from(passed.contains(token));
            println!("TIME|rigyard-offrig|{phase}|{rep}|{token}|{hold_ms}|{submit}|{end}|{ok}");
        }
    }
    let hosts = lab.ledger.hosts(tick).unwrap();
    let queued = submitted
        .iter()
        .filter(|job| {
            matches!(
                lab.ledger.status(**job, 1, tick).unwrap(),
                Status::Queued(_)
            )
        })
        .count() as u64;
    let mut values = score(&lab, &work, &passed);
    values.extend([
        ("submissions", submits),
        ("admitted", admits - rejected),
        ("refused", refuses + rejected),
        ("finished", count(OutcomeClass::Succeeded)),
        ("failed", failed),
        ("unknown", count(OutcomeClass::Unknown)),
        ("workload_jobs", 60),
        ("limit_max", limit_max),
        ("peak_alive", peak),
        ("peak_sampled", peak_sampled as u64),
        ("overload_starts", over),
        ("rest_active", lab.ledger.active().unwrap().len() as u64),
        (
            "rest_cpu",
            hosts
                .iter()
                .map(|h| h.nano_cpus.saturating_sub(h.nano_cpus_free))
                .sum(),
        ),
        (
            "rest_mem",
            hosts
                .iter()
                .map(|h| h.memory_bytes.saturating_sub(h.memory_free))
                .sum(),
        ),
        ("rest_queued", queued),
        (
            "rest_quarantined",
            lab.adapter.store.quarantined().unwrap().len() as u64,
        ),
        (
            "rest_held",
            lab.adapter.store.journal.held_jobs().unwrap().len() as u64,
        ),
        (
            "rest_problems",
            (lab.ledger.check().unwrap().len() + lab.adapter.store.journal.check().unwrap().len())
                as u64,
        ),
    ]);
    for (metric, value) in values {
        emit("rigyard-offrig", phase, rep, metric, value);
    }
}

#[test]
fn standalone_offrig_takes_the_same_inputs_and_is_counted_867() {
    for rep in 0..repetitions() {
        standalone(rep);
    }
}

#[test]
fn rigyard_with_offrig_takes_the_same_inputs_in_every_phase_and_is_counted_867() {
    for rep in 0..repetitions() {
        for phase in ["two_slots", "one_slot", "reduce"] {
            rigyard_offrig(phase, rep);
        }
    }
}

#[test]
fn a_run_without_admission_is_seen_as_an_overload_by_the_same_counting_867() {
    std::env::set_var(CANARY_NAME, CANARY_VALUE);
    let lab = Lab::new(&RIGS, 2);
    let sampler = sample(lab.dir.join("far"), Arc::new(AtomicU64::new(2)));
    let mut kids: Vec<Child> = (0..6)
        .map(|n| {
            let (marker, token) = (format!("RIGYARD_ATTEMPT_ID=c{n}"), format!("c{n}-1"));
            Command::new(lab.bin().join("offrig"))
                .current_dir(&lab.root)
                .args(["run", "--rig", "rig-a", "--json=stream", "--report-file"])
                .arg(lab.dir.join("work").join(format!("c{n}.json")))
                .args(["-e", marker.as_str(), "--", "ok", token.as_str(), "300"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for kid in &mut kids {
        assert_eq!(kid.wait().unwrap().code(), Some(0));
    }
    let (peak, over) = sampler.finish();
    println!("CONTROL|no admission peak {peak} starts over the limit {over}");
    assert!(
        peak > 2 && over > 0,
        "the counting cannot see an overload: peak {peak}, over {over}"
    );
    emit("control", "overload", 0, "overload_seen", 1);
}
