//! `busfactory doctor --devq` (#414): can this machine reach the coordinator, can the manager be
//! asked, which nodes would take a job and why the others would not, and are the approved images
//! in their registry. It only reads.

use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use busfactory_devq_core::api::ListQuery;
use busfactory_devq_core::backend::{Backend, BackendError};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::outcome::exit;
use busfactory_devq_core::{
    Availability, DevqError, ErrorCode, JobState, JobStatus, WorkerInfo,
};
use serde::Serialize;

use crate::client::HttpClient;
use crate::swarm::SwarmBackend;

/// How long one question may take.
const PROBE: Duration = Duration::from_secs(15);

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Ok,
    /// Could not be checked from here, or works with a catch.
    Warn,
    Fail,
}

#[derive(Serialize)]
struct Check {
    check: String,
    verdict: Verdict,
    detail: String,
}

#[derive(Serialize)]
struct Node {
    hostname: String,
    id: String,
    availability: Availability,
    /// Why no job is placed here; empty for a node that takes jobs.
    not_taking_jobs: Vec<String>,
}

#[derive(Serialize)]
struct Report {
    ok: bool,
    checks: Vec<Check>,
    nodes: Vec<Node>,
}

fn check(name: impl Into<String>, verdict: Verdict, detail: impl Into<String>) -> Check {
    Check {
        check: name.into(),
        verdict,
        detail: detail.into(),
    }
}

async fn timed<T>(ask: impl Future<Output = Result<T, BackendError>>) -> Result<T, String> {
    match tokio::time::timeout(PROBE, ask).await {
        Ok(answer) => answer.map_err(|e| e.message),
        Err(_) => Err(format!("no answer in {}s", PROBE.as_secs())),
    }
}

fn stuck(jobs: &[JobStatus], now_ms: u64, limit_ms: u64) -> Vec<Check> {
    jobs.iter()
        .filter(|j| {
            matches!(
                j.state,
                JobState::Submitted
                    | JobState::Starting
                    | JobState::Collecting
                    | JobState::CancelRequested
            )
        })
        .filter(|j| now_ms.saturating_sub(j.updated_at_ms) >= limit_ms)
        .map(|j| {
            let minutes = now_ms.saturating_sub(j.updated_at_ms) / 60_000;
            check(
                "stuck job",
                Verdict::Warn,
                format!(
                    "{id} has been {state} for {minutes} min: busfactory --devq cancel --force {id}, then busfactory --devq retry {id} to run it again",
                    id = j.id,
                    state = j.state.as_str(),
                ),
            )
        })
        .collect()
}

fn node(worker: WorkerInfo, mut why: Vec<String>) -> Node {
    match worker.availability {
        Availability::Ready => {}
        Availability::Draining => why.push("drained or paused".into()),
        Availability::Down => why.push("down".into()),
        Availability::Unknown => why.push("state unknown".into()),
    }
    Node {
        hostname: worker.hostname,
        id: worker.id,
        availability: worker.availability,
        not_taking_jobs: why,
    }
}

async fn examine(config: &DevqConfig) -> Report {
    let mut checks = Vec::new();

    // What a client of this pool sees.
    let mut seen = None;
    match HttpClient::connect(config) {
        Err(e) => checks.push(check("client", Verdict::Fail, e.message)),
        Ok(client) => {
            checks.push(check("client", Verdict::Ok, "URL and token file read"));
            match tokio::time::timeout(PROBE, client.workers()).await {
                Ok(Ok(reply)) => {
                    checks.push(check(
                        "coordinator",
                        Verdict::Ok,
                        format!("answers at {}", config.client.url),
                    ));
                    seen = Some(reply);
                    let mut jobs = Vec::new();
                    for state in [
                        JobState::Submitted,
                        JobState::Starting,
                        JobState::Collecting,
                        JobState::CancelRequested,
                    ] {
                        let query = ListQuery {
                            state: Some(state),
                            limit: Some(100),
                            ..ListQuery::default()
                        };
                        if let Ok(Ok(page)) = tokio::time::timeout(PROBE, client.list(&query)).await
                        {
                            jobs.extend(page.jobs);
                        }
                    }
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
                    checks.extend(stuck(&jobs, now_ms, Duration::from_secs(600).as_millis() as u64));
                }
                Ok(Err(e)) => checks.push(check("coordinator", Verdict::Fail, e.message)),
                Err(_) => checks.push(check(
                    "coordinator",
                    Verdict::Fail,
                    format!("no answer from {}", config.client.url),
                )),
            }
        }
    }

    // What Docker on this machine says. Only the coordinator's host needs to be a manager.
    let swarm = SwarmBackend::new(None, &config.pool.name, &config.pool.node_label);
    let local = timed(swarm.health()).await;
    let managed_elsewhere = seen.as_ref().is_some_and(|s| s.backend_healthy);
    checks.push(match (&seen, &local) {
        (Some(s), _) if !s.backend_healthy => check(
            "manager",
            Verdict::Fail,
            format!(
                "the coordinator cannot use it: {}",
                s.backend_error.as_deref().unwrap_or("no reason given")
            ),
        ),
        (_, Ok(what)) => check("manager", Verdict::Ok, what.clone()),
        (Some(_), Err(e)) => check(
            "manager",
            Verdict::Ok,
            format!("healthy for the coordinator (Docker here: {e})"),
        ),
        (None, Err(e)) => check("manager", Verdict::Fail, e.clone()),
    });

    if local.is_ok() {
        if let Ok(Ok(left)) = tokio::time::timeout(PROBE, swarm.leftovers()).await {
            for l in left {
                checks.push(check(
                    "leftover container",
                    Verdict::Warn,
                    format!(
                        "{} is still running on {} although its service is gone: ssh {} docker rm -f {}",
                        l.service, l.worker, l.worker, l.container
                    ),
                ));
            }
        }
    }

    let mut nodes = Vec::new();
    let explained = match &local {
        Ok(_) => Some(timed(swarm.nodes()).await),
        Err(_) => None,
    };
    let mut takers = Vec::new();
    match (explained, seen) {
        (Some(Ok(found)), _) => {
            for (worker, why) in found {
                let platform = worker.platform;
                let n = node(worker, why);
                if n.not_taking_jobs.is_empty() {
                    takers.push(platform);
                }
                nodes.push(n);
            }
        }
        (_, Some(reply)) => {
            for worker in reply.workers {
                let (eligible, platform) = (worker.eligible, worker.platform);
                let why = if eligible {
                    Vec::new()
                } else {
                    vec!["not eligible (run doctor on the manager for the reason)".into()]
                };
                let n = node(worker, why);
                if n.not_taking_jobs.is_empty() {
                    takers.push(platform);
                }
                nodes.push(n);
            }
        }
        (Some(Err(e)), None) => checks.push(check("nodes", Verdict::Fail, e)),
        (None, None) => {}
    }
    if !nodes.is_empty() {
        let verdict = if takers.is_empty() {
            Verdict::Fail
        } else {
            Verdict::Ok
        };
        checks.push(check(
            "nodes",
            verdict,
            format!("{} of {} take jobs", takers.len(), nodes.len()),
        ));
    }

    // The registry is asked through the local manager, which is what pulls the image.
    if config.images.is_empty() {
        let verdict = if local.is_ok() || !managed_elsewhere {
            Verdict::Fail
        } else {
            Verdict::Warn
        };
        checks.push(check(
            "images",
            verdict,
            "no image is approved: add [images.<alias>] to the config",
        ));
    }
    for (alias, image) in &config.images {
        let name = format!("image {alias}");
        if local.is_err() {
            checks.push(check(
                name,
                Verdict::Warn,
                "no manager here to ask the registry; run doctor on the coordinator's host",
            ));
            continue;
        }
        checks.push(match timed(swarm.check_image(&image.reference)).await {
            Err(e) => check(name, Verdict::Fail, format!("{}: {e}", image.reference)),
            Ok(()) if !takers.contains(&image.platform) => check(
                name,
                Verdict::Fail,
                format!(
                    "in its registry, but no node that takes jobs is {:?}",
                    image.platform.arch
                ),
            ),
            Ok(()) => check(
                name,
                Verdict::Ok,
                format!("{} is in its registry", image.reference),
            ),
        });
    }

    checks.push(check(
        "register",
        Verdict::Ok,
        "agents on this machine run `busfactory --devq run --register` to tell an open session about a job",
    ));

    Report {
        ok: checks.iter().all(|c| c.verdict != Verdict::Fail),
        checks,
        nodes,
    }
}

/// Exit 0 when nothing failed, [`exit::INFRASTRUCTURE`] when something did, and
/// [`exit::VALIDATION`] for a config that cannot be read.
pub fn run(config: Option<&Path>, json: bool) -> u8 {
    let loaded = DevqConfig::load(discover(config).as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
        Ok(runtime.block_on(examine(&config)))
    });
    let report = match loaded {
        Ok(report) => report,
        Err(e) => {
            eprintln!("devq: {} [{}]", e.message, e.code.as_str());
            return exit::VALIDATION;
        }
    };
    // Engine and coordinator text goes to a terminal: no control characters.
    let plain = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let mut out = std::io::stdout().lock();
    if json {
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string(&report).unwrap_or_default()
        );
    } else {
        for c in &report.checks {
            let verdict = match c.verdict {
                Verdict::Ok => "ok",
                Verdict::Warn => "warn",
                Verdict::Fail => "FAIL",
            };
            let _ = writeln!(out, "{verdict:<4}  {:<14}  {}", c.check, plain(&c.detail));
        }
        for n in &report.nodes {
            let why = if n.not_taking_jobs.is_empty() {
                "takes jobs".to_string()
            } else {
                format!("takes no jobs: {}", n.not_taking_jobs.join("; "))
            };
            let _ = writeln!(out, "      node {}  {}", plain(&n.hostname), plain(&why));
        }
    }
    if report.ok {
        0
    } else {
        exit::INFRASTRUCTURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_devq_core::{AttemptId, AttemptStatus, JobId, JobRequest};

    fn job(state: JobState, updated_at_ms: u64) -> JobStatus {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        JobStatus {
            id: JobId::new(),
            state,
            reason: None,
            attempt: AttemptStatus {
                id: AttemptId::new(),
                number: 1,
                state,
                worker_id: None,
                created_at_ms: 0,
                started_at_ms: None,
                finished_at_ms: None,
                outcome: None,
            },
            request,
            principal: "alice".into(),
            created_at_ms: 0,
            updated_at_ms,
        }
    }

    #[test]
    fn a_job_stuck_in_a_transitional_state_is_listed_with_the_command_that_clears_it() {
        let now = 10_000_000;
        let limit = 600_000;
        let stuck_cancel = job(JobState::CancelRequested, now - 3_600_000);
        let stuck_starting = job(JobState::Starting, now - 1_800_000);
        let fresh = job(JobState::CancelRequested, now - 1_000);
        let waiting = job(JobState::PendingCapacity, now - 3_600_000);
        let running = job(JobState::Running, now - 3_600_000);
        let found = stuck(
            &[stuck_cancel.clone(), stuck_starting.clone(), fresh, waiting, running],
            now,
            limit,
        );
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|c| c.verdict == Verdict::Warn));
        assert!(found[0].detail.contains(&stuck_cancel.id.to_string()));
        assert!(found[0]
            .detail
            .contains(&format!("busfactory --devq cancel --force {}", stuck_cancel.id)));
        assert!(found[1].detail.contains(&stuck_starting.id.to_string()));
        assert!(found[1].detail.contains("starting"));
    }

    #[test]
    fn nothing_stuck_lists_nothing() {
        let now = 10_000_000;
        let jobs = [job(JobState::Starting, now - 1_000), job(JobState::Succeeded, 0)];
        assert!(stuck(&jobs, now, 600_000).is_empty());
    }
}
