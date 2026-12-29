#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "../compat_866/world.rs"]
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use world::*;

const WORKLOAD: &str = include_str!("../../../../tools/rigyard/ry-01/trace/workload.json");
const REPETITIONS: usize = 5;
const CANARY_NAME: &str = "RY15_CANARY_SECRET";
const CANARY_VALUE: &str = "ry15-canary-value-5f3a9c";

fn emit(arm: &str, rep: usize, metric: &str, value: impl std::fmt::Display) {
    println!("PILOT|{arm}|two_slots|{rep}|{metric}|{value}");
}

fn arm(builds: &Builds, hooked: bool, rep: usize) {
    let name = if hooked { "local-rigyard" } else { "native-wf" };
    let workload: Value = serde_json::from_str(WORKLOAD).unwrap();
    let world = World::new(
        builds,
        hooked,
        "slots = 2\nreserve_gb = 0",
        &["alpha", "beta"],
    );
    let sampler = Sampler::start(world.log());
    let exits: Mutex<Vec<(String, Option<i32>)>> = Mutex::new(Vec::new());
    let times: Mutex<Vec<(String, u64, u128, u128)>> = Mutex::new(Vec::new());
    let origin = Instant::now();
    thread::scope(|scope| {
        for client in workload["clients"].as_array().unwrap() {
            let (world, exits, times) = (&world, &exits, &times);
            scope.spawn(move || {
                let project = if client["project"] == "A" {
                    "alpha"
                } else {
                    "beta"
                };
                for job in client["jobs"].as_array().unwrap() {
                    let token = job["job"].as_str().unwrap();
                    let hold = format!("{:.2}", job["ticks"].as_u64().unwrap() as f64 * 0.01);
                    let mut command = world.prog(project, token, "ms", &hold);
                    command.env(CANARY_NAME, CANARY_VALUE);
                    let submit = origin.elapsed().as_micros();
                    let code = command.spawn().unwrap().wait().unwrap().code();
                    let end = origin.elapsed().as_micros();
                    let hold_ms = job["ticks"].as_u64().unwrap() * 10;
                    times
                        .lock()
                        .unwrap()
                        .push((token.to_string(), hold_ms, submit, end));
                    exits.lock().unwrap().push((token.to_string(), code));
                }
            });
        }
    });
    let peak_sampled = sampler.stop();
    let exits = exits.into_inner().unwrap();

    let mut per: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let (mut alive, mut peak, mut over) = (0u64, 0u64, 0u64);
    for line in world.events() {
        if let Some(tag) = line.strip_prefix("S ") {
            per.entry(tag.to_string()).or_default().0 += 1;
            over += u64::from(alive >= 2);
            alive += 1;
            peak = peak.max(alive);
        } else if let Some(tag) = line.strip_prefix("E ") {
            per.entry(tag.to_string()).or_default().1 += 1;
            alive = alive.saturating_sub(1);
        }
    }
    let mut held = world.held();
    for _ in 0..200 {
        if held == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        held = world.held();
    }

    let events = if hooked {
        world.ledger().events().unwrap()
    } else {
        Vec::new()
    };
    let kind = |wanted: &str| events.iter().filter(|e| e.kind == wanted).count() as u64;
    let seen = |token: &str| per.get(token).copied().unwrap_or((0, 0));
    let started = exits.iter().filter(|(t, _)| seen(t).0 > 0).count() as u64;
    let valid: BTreeSet<String> = exits
        .iter()
        .filter(|(t, code)| *code == Some(0) && seen(t) == (1, 1))
        .map(|(t, _)| t.clone())
        .collect();
    let finished = valid.len() as u64;
    let unknown = exits
        .iter()
        .filter(|(t, code)| seen(t).0 > 0 && code.is_none())
        .count() as u64;
    let mut leaks = 0u64;
    let mut stack = vec![world.base.clone()];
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
    let ledger = hooked.then(|| world.ledger());
    let values: Vec<(&str, u64)> = vec![
        (
            "submissions",
            if hooked {
                kind("SUBMIT")
            } else {
                exits.len() as u64
            },
        ),
        ("admitted", if hooked { kind("ADMIT") } else { started }),
        (
            "refused",
            if hooked {
                kind("REFUSE")
            } else {
                exits.len() as u64 - started
            },
        ),
        ("finished", finished),
        ("failed", started - finished - unknown),
        ("unknown", unknown),
        ("valid_checks", finished),
        ("workload_jobs", exits.len() as u64),
        ("limit_max", 2),
        ("peak_alive", peak),
        ("peak_sampled", peak_sampled as u64),
        ("overload_starts", over),
        (
            "duplicate_executions",
            per.values().map(|(s, _)| s.saturating_sub(1)).sum::<u64>(),
        ),
        ("leaks", leaks),
        (
            "false_passes",
            exits
                .iter()
                .filter(|(t, code)| *code == Some(0) && seen(t).1 == 0)
                .count() as u64,
        ),
        ("unsafe_fallbacks", world.calls().len() as u64),
        (
            "rest_active",
            ledger
                .as_ref()
                .map_or(held as u64, |l| l.active().unwrap().len() as u64),
        ),
        (
            "rest_queued",
            kind("SUBMIT").saturating_sub(kind("ADMIT") + kind("REFUSE") + kind("CANCEL")),
        ),
        (
            "rest_problems",
            ledger
                .as_ref()
                .map_or(0, |l| l.check().unwrap().len() as u64),
        ),
    ];
    for (metric, value) in values {
        emit(name, rep, metric, value);
    }
    if std::env::var_os("RY15_TIMED").is_some() {
        for (token, hold_ms, submit, end) in times.into_inner().unwrap() {
            let ok = u8::from(valid.contains(&token));
            println!("TIME|{name}|two_slots|{rep}|{token}|{hold_ms}|{submit}|{end}|{ok}");
        }
    }
}

#[test]
fn the_same_twenty_clients_through_native_wave_factory_and_local_rigyard_are_counted_867() {
    let Some(builds) = builds() else { return };
    let repetitions = std::env::var("RY15_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(REPETITIONS);
    for rep in 0..repetitions {
        let flip = std::env::var_os("RY15_TIMED").is_some()
            && (20261228u64 ^ (rep as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)).rotate_left(17) & 1
                == 1;
        arm(&builds, flip, rep);
        arm(&builds, !flip, rep);
    }
}
