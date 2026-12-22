//! `busfactory doctor --devq` (#414): can this machine reach the coordinator, can the manager be
//! asked, which nodes would take a job and why the others would not, and are the approved images
//! in their registry. It only reads.

use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use busfactory_devq_core::backend::{Backend, BackendError};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::outcome::exit;
use busfactory_devq_core::{Availability, DevqError, ErrorCode, WorkerInfo};
use serde::Serialize;

use crate::client::{coordinator_url, HttpClient, COORDINATOR_URL_ENV};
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
pub struct Report {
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

pub async fn examine(config: &DevqConfig) -> Report {
    let mut checks = Vec::new();

    // What a client of this pool sees.
    let mut seen = None;
    let mut pool_images = None;
    match HttpClient::connect(config) {
        Err(e) => checks.push(check("client", Verdict::Fail, e.message)),
        Ok(client) => {
            checks.push(check("client", Verdict::Ok, "URL and token file read"));
            match tokio::time::timeout(PROBE, client.workers()).await {
                Ok(Ok(reply)) => {
                    let (url, source) = coordinator_url(
                        config,
                        std::env::var(COORDINATOR_URL_ENV).ok().as_deref(),
                    );
                    checks.push(check(
                        "coordinator",
                        Verdict::Ok,
                        format!("answers at {url} ({source})"),
                    ));
                    if let Ok(Ok(pointer)) = tokio::time::timeout(PROBE, client.pointer()).await {
                        if let Some(moved) = pointer
                            .url
                            .filter(|moved| moved.trim_end_matches('/') != url.trim_end_matches('/'))
                        {
                            checks.push(check(
                                "discovery",
                                Verdict::Warn,
                                format!(
                                    "the coordinator of pool {} publishes {moved}, not {url}; set client.url (or {COORDINATOR_URL_ENV}) to it",
                                    pointer.pool
                                ),
                            ));
                        }
                    }
                    seen = Some(reply);
                    pool_images = tokio::time::timeout(PROBE, client.images())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|r| r.images);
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

    let approved = pool_images.as_ref().unwrap_or(&config.images);
    if approved.is_empty() {
        let verdict = if local.is_ok() || !managed_elsewhere {
            Verdict::Fail
        } else {
            Verdict::Warn
        };
        checks.push(check(
            "images",
            verdict,
            "no image is approved: add [images.<alias>] to the coordinator's config",
        ));
    } else if pool_images.is_some() {
        let names: Vec<&str> = approved.keys().map(String::as_str).collect();
        checks.push(check(
            "images",
            Verdict::Ok,
            format!("the coordinator approves {}", names.join(", ")),
        ));
        let drifted: Vec<&str> = config
            .images
            .iter()
            .filter(|(alias, image)| approved.get(*alias) != Some(*image))
            .map(|(alias, _)| alias.as_str())
            .collect();
        if !drifted.is_empty() {
            checks.push(check(
                "images drift",
                Verdict::Warn,
                format!(
                    "[images] in this config differ from the coordinator's for {}; remove them, the coordinator's list is used",
                    drifted.join(", ")
                ),
            ));
        }
    }
    for (name, profile) in &config.profiles {
        let Some(alias) = profile.image.as_deref() else {
            continue;
        };
        if !approved.is_empty() && !approved.contains_key(alias) {
            let names: Vec<&str> = approved.keys().map(String::as_str).collect();
            checks.push(check(
                format!("profile {name}"),
                Verdict::Fail,
                format!(
                    "image {alias:?} is not approved by the pool; it approves {}",
                    names.join(", ")
                ),
            ));
        }
    }
    for (alias, image) in approved {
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
