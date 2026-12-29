use std::collections::BTreeMap;
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{ErrorCode, PassengerState, ResourceRequest, TicketId};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const WORKLOAD: &str = include_str!("../../../tools/rigyard/ry-01/trace/workload.json");
const MAX_TICKS: u64 = 2000;

struct Client {
    name: String,
    project: String,
    jobs: Vec<(String, u64)>,
    next: usize,
    current: Option<(TicketId, u64, u64)>,
    admitted: u64,
    refused: u64,
    finished: u64,
}

async fn run_trace(phase: &str, accepted_cap: Option<u32>) -> Value {
    let workload: Value = serde_json::from_str(WORKLOAD).unwrap();
    let spec = workload["phases"][phase].clone();
    let limit = spec["limit"].as_u64().unwrap();
    let lower_to = spec["lower_to"].as_u64();
    let after = spec["after_jobs_done"].as_u64().unwrap_or(0);

    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for n in 1..=limit {
        backend.add_bus(
            &format!("w{n}"),
            ResourceRequest {
                nano_cpus: 1_000_000_000,
                memory_bytes: GIB,
            },
        );
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    if let Some(cap) = accepted_cap {
        config.fleet.max_accepted_passengers = cap;
    }
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();

    let mut clients: Vec<Client> = workload["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| Client {
            name: c["client"].as_str().unwrap().to_string(),
            project: match c["project"].as_str().unwrap() {
                "A" => "small".to_string(),
                _ => "large".to_string(),
            },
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
            next: 0,
            current: None,
            admitted: 0,
            refused: 0,
            finished: 0,
        })
        .collect();
    clients.sort_by(|a, b| a.name.cmp(&b.name));

    let mut start_order: Vec<Value> = Vec::new();
    let mut submitted_at: BTreeMap<String, u64> = BTreeMap::new();
    let mut waits: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut running_series: Vec<u64> = Vec::new();
    let mut max_running = 0;
    let mut starts_over_limit = 0;
    let mut lowered_at: Option<u64> = None;
    let mut done_total = 0;
    let mut tick = 0;
    let total_jobs: u64 = clients.iter().map(|c| c.jobs.len() as u64).sum();

    while done_total < total_jobs && tick < MAX_TICKS {
        let mut ended = Vec::new();
        for c in &clients {
            if let Some((id, _, end)) = c.current {
                if end <= tick {
                    ended.push(service_name("local", id, 1));
                }
            }
        }
        for name in &ended {
            backend.finish(name, 0);
        }
        coordinator.reconcile().await.unwrap();
        coordinator.reconcile().await.unwrap();

        for c in clients.iter_mut() {
            let who = Principal {
                name: c.name.clone(),
                operator: false,
            };
            if let Some((id, _, end)) = c.current {
                if end <= tick
                    && coordinator.status(&who, id).unwrap().state == PassengerState::Succeeded
                {
                    c.finished += 1;
                    c.current = None;
                    done_total += 1;
                }
            }
        }
        if let Some(lower) = lower_to {
            if lowered_at.is_none() && done_total >= after {
                for n in (lower + 1)..=limit {
                    backend.set_availability(&format!("w{n}"), Availability::Draining);
                }
                lowered_at = Some(tick);
            }
        }

        for c in clients.iter_mut() {
            if c.current.is_some() || c.next >= c.jobs.len() {
                continue;
            }
            let (job, ticks) = c.jobs[c.next].clone();
            let who = Principal {
                name: c.name.clone(),
                operator: false,
            };
            let request = serde_json::from_value(json!({
                "argv": ["cargo", "test"],
                "image": "rust",
                "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
                "execution_timeout_seconds": 600,
                "idempotency_key": job,
                "project": c.project,
                "driver": c.name,
            }))
            .unwrap();
            match coordinator.submit(&who, &request) {
                Ok(reply) => {
                    c.admitted += 1;
                    c.next += 1;
                    c.current = Some((reply.ticket_id, ticks, u64::MAX));
                    submitted_at.insert(job, tick);
                }
                Err(e) => {
                    assert_eq!(e.code, ErrorCode::QuotaExceeded);
                    c.refused += 1;
                }
            }
        }
        coordinator.reconcile().await.unwrap();
        coordinator.reconcile().await.unwrap();

        let mut started: Vec<(TicketId, String)> = Vec::new();
        for c in clients.iter_mut() {
            let who = Principal {
                name: c.name.clone(),
                operator: false,
            };
            if let Some((id, ticks, end)) = c.current {
                if end == u64::MAX
                    && coordinator.status(&who, id).unwrap().state == PassengerState::Running
                {
                    c.current = Some((id, ticks, tick + ticks));
                    started.push((id, c.jobs[c.next - 1].0.clone()));
                }
            }
        }
        started.sort_by_key(|(id, _)| *id);
        let running = clients
            .iter()
            .filter(|c| matches!(c.current, Some((_, _, end)) if end != u64::MAX))
            .count() as u64;
        for (_, job) in &started {
            start_order.push(json!([tick, job]));
            let project = clients
                .iter()
                .find(|c| c.jobs.iter().any(|(j, _)| j == job))
                .unwrap()
                .project
                .clone();
            waits
                .entry(project)
                .or_default()
                .push(tick - submitted_at[job]);
        }
        let in_force = match lowered_at {
            Some(_) => lower_to.unwrap(),
            None => limit,
        };
        if !started.is_empty() && running > in_force {
            starts_over_limit += started.len() as u64;
        }
        max_running = max_running.max(running);
        running_series.push(running);
        clock.advance(1000);
        tick += 1;
    }

    let queue = coordinator.queue().await.unwrap();
    let mut fleet = serde_json::to_value(coordinator.fleet_status().await).unwrap();
    for key in [
        "pass_duration_ms",
        "pass_duration_ms_p50",
        "pass_duration_ms_p95",
    ] {
        fleet.as_object_mut().unwrap().remove(key);
    }
    let per_client: BTreeMap<String, Value> = clients
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                json!({"admitted": c.admitted, "refused": c.refused, "finished": c.finished}),
            )
        })
        .collect();
    let per_project: BTreeMap<String, Value> = waits
        .iter()
        .map(|(p, v)| {
            (
                p.clone(),
                json!({
                    "starts": v.len(),
                    "wait_ticks_max": v.iter().max().unwrap(),
                    "wait_ticks_mean_x100": v.iter().sum::<u64>() * 100 / v.len() as u64,
                }),
            )
        })
        .collect();
    json!({
        "phase": phase,
        "accepted_cap": accepted_cap,
        "limit": limit,
        "lowered_at_tick": lowered_at,
        "jobs_total": total_jobs,
        "jobs_finished": done_total,
        "ticks": tick,
        "creates": backend.creates(),
        "max_running": max_running,
        "starts_over_limit": starts_over_limit,
        "running_series": running_series,
        "start_order": start_order,
        "per_client": per_client,
        "per_project": per_project,
        "at_rest": {
            "queued": queue.queued,
            "outstanding": queue.outstanding,
            "fleet": fleet,
        },
    })
}

async fn twice(phase: &str, accepted_cap: Option<u32>) -> Value {
    let first = run_trace(phase, accepted_cap).await;
    let second = run_trace(phase, accepted_cap).await;
    assert_eq!(first, second, "{phase}: two runs differ");
    println!("LEDGER {}", serde_json::to_string(&first).unwrap());
    assert_eq!(
        first["jobs_finished"], first["jobs_total"],
        "{phase}: not all jobs finished"
    );
    assert_eq!(
        first["creates"], first["jobs_total"],
        "{phase}: a job was created more than once"
    );
    assert_eq!(first["at_rest"]["outstanding"], 0);
    first
}

#[tokio::test]
async fn two_slots_run_twice_with_the_same_ledger() {
    let ledger = twice("two_slots", None).await;
    assert_eq!(ledger["max_running"], 2);
    assert_eq!(ledger["starts_over_limit"], 0);
}

#[tokio::test]
async fn one_slot_runs_twice_with_the_same_ledger() {
    let ledger = twice("one_slot", None).await;
    assert_eq!(ledger["max_running"], 1);
    assert_eq!(ledger["starts_over_limit"], 0);
}

#[tokio::test]
async fn lowering_two_slots_to_one_runs_twice_with_the_same_ledger() {
    let ledger = twice("reduce", None).await;
    assert_eq!(ledger["max_running"], 2);
    assert!(ledger["lowered_at_tick"].is_u64());
}

#[tokio::test]
async fn refusals_over_the_fleet_cap_are_counted_and_repeat() {
    let ledger = twice("two_slots", Some(12)).await;
    let refused: u64 = ledger["per_client"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["refused"].as_u64().unwrap())
        .sum();
    assert!(refused > 0);
}

#[tokio::test]
async fn the_ledger_matches_the_checked_in_golden() {
    let mut now = Vec::new();
    for (phase, cap) in [
        ("two_slots", None),
        ("one_slot", None),
        ("reduce", None),
        ("two_slots", Some(12)),
    ] {
        now.push(run_trace(phase, cap).await);
    }
    let now = Value::Array(now);
    println!("GOLDEN {}", serde_json::to_string_pretty(&now).unwrap());
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/rigyard/ry-01/trace-ledger.json"
    );
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(path).expect("docs/rigyard/ry-01/trace-ledger.json is missing"),
    )
    .unwrap();
    assert_eq!(golden, now);
}
