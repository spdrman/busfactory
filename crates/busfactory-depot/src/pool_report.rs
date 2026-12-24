use std::collections::{BTreeMap, BTreeSet};

use busfactory_depot_core::api::{
    CacheChain, CacheLeftover, CacheStatus, ListQuery, PoolStatus, ProfileQueue, QueueResponse, Reapable, Spread,
    WorkersResponse, MAX_LIST_LIMIT, REPORT_FIELDS,
};
use busfactory_depot_core::io_attribution::IoTop;
use busfactory_depot_core::slow_pass::SlowPass;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::worker::NodeLoad;
use busfactory_depot_core::{
    Availability, DepotError, ErrorCode, JobId, JobState, JobStatus, OomEvidence, ResourceRequest, WorkerInfo,
};
use serde::{Deserialize, Serialize};

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeReport {
    pub id: String,
    pub hostname: String,
    pub arch: String,
    pub eligible: bool,
    pub availability: Availability,
    pub capacity: ResourceRequest,
    pub reserved: Option<ResourceRequest>,
    pub reserved_cpu_percent: Option<u32>,
    pub reserved_memory_percent: Option<u32>,
    pub binds_first: Option<String>,
    pub measured: Option<NodeLoad>,
    pub io_top: Option<IoTop>,
    pub anon_peak_percent_of_reserved_hour: Spread,
    pub running_jobs: u32,
    pub idle_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassReport {
    pub last_ms: Option<u64>,
    pub held: Option<String>,
    pub slow: Option<String>,
    pub slow_pass: Option<SlowPass>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueReport {
    pub queued: u32,
    pub outstanding: u32,
    pub oldest_pending_age_ms: Option<u64>,
    pub states: BTreeMap<String, u32>,
    pub profiles: Vec<ProfileQueue>,
    pub cache_chains: Vec<CacheChain>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitReport {
    pub queue_wait_ms_hour: Spread,
    pub queue_wait_ms_day: Spread,
    pub run_time_ms_hour: Spread,
    pub run_time_ms_day: Spread,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerLeftover {
    pub job: JobId,
    pub worker: Option<String>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverReport {
    pub cache_volumes: Vec<CacheLeftover>,
    pub containers: Vec<ContainerLeftover>,
    pub reapable: Vec<Reapable>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheRemoval {
    pub key: String,
    pub started_ms: Option<u64>,
    pub nodes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalReport {
    pub stuck_container_removals_now: u64,
    pub cache_keys: Vec<CacheRemoval>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCounts {
    pub submitted: u32,
    pub started: u32,
    pub finished: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchJobs {
    pub running_now: u32,
    pub queued_now: u32,
    pub last_15m: JobCounts,
    pub last_hour: JobCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    IdleNode,
    CacheKeyChain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleReason {
    MemoryBoundElsewhere,
    FitsHereNotPlaced,
    OtherArchBackedUp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flag {
    pub kind: FlagKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<IdleReason>,
    pub node: Option<String>,
    pub cache_key: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolReport {
    pub schema: u32,
    pub observed_at_ms: u64,
    pub nodes: Vec<NodeReport>,
    pub passes: PassReport,
    pub queue: QueueReport,
    pub waits: WaitReport,
    pub leftovers: LeftoverReport,
    pub pending_removals: RemovalReport,
    pub jobs: BTreeMap<String, ArchJobs>,
    pub flags: Vec<Flag>,
    pub unavailable: Vec<String>,
}

fn spread(mut values: Vec<u64>) -> Spread {
    values.sort_unstable();
    let n = values.len();
    if n == 0 {
        return Spread::default();
    }
    let at = |percent: usize| values[(n * percent).div_ceil(100).max(1) - 1];
    Spread { count: u32::try_from(n).unwrap_or(u32::MAX), p50: at(50), p95: at(95) }
}

fn node(now: u64, w: &WorkerInfo, workers: &WorkersResponse, pool: &PoolStatus, jobs: &[JobStatus]) -> NodeReport {
    let here = || {
        jobs.iter()
            .filter(|j| j.attempt.worker_id.as_deref() == Some(w.id.as_str()))
    };
    let running_jobs = here().filter(|j| j.state.is_outstanding()).count() as u32;
    let percent = |used: u64, total: u64| {
        (total > 0).then(|| u32::try_from(used.saturating_mul(100) / total).unwrap_or(u32::MAX))
    };
    let unreserved = w
        .reserved
        .is_none_or(|r| r.nano_cpus == 0 && r.memory_bytes == 0);
    let idle_ms = (running_jobs == 0 && unreserved).then(|| {
        here()
            .filter_map(|j| j.attempt.finished_at_ms)
            .max()
            .map_or(HOUR_MS, |at| now.saturating_sub(at).min(HOUR_MS))
    });
    NodeReport {
        id: w.id.clone(),
        hostname: w.hostname.clone(),
        arch: w.platform.arch.as_str().to_string(),
        eligible: w.eligible,
        availability: w.availability,
        capacity: w.total,
        reserved: w.reserved,
        reserved_cpu_percent: w.reserved.and_then(|r| percent(r.nano_cpus, w.total.nano_cpus)),
        reserved_memory_percent: w.reserved.and_then(|r| percent(r.memory_bytes, w.total.memory_bytes)),
        binds_first: pool
            .workers
            .iter()
            .find(|u| u.id == w.id)
            .and_then(|u| u.binds_first.clone()),
        measured: w.load,
        io_top: workers.io_top.get(&w.id).cloned(),
        anon_peak_percent_of_reserved_hour: spread(
            here()
                .filter(|j| j.attempt.finished_at_ms.is_none_or(|at| at >= now.saturating_sub(HOUR_MS)))
                .filter_map(|j| {
                    let reserved = j.request.reservation().memory_bytes;
                    let killed = j.attempt.outcome.as_ref().is_some_and(|o| o.oom != OomEvidence::None);
                    let peak = j.attempt.peak_anon_bytes.filter(|_| !killed).or(j.attempt.peak_memory_bytes)?;
                    (reserved > 0).then(|| peak.saturating_mul(100) / reserved)
                })
                .collect(),
        ),
        running_jobs,
        idle_ms,
    }
}

fn idle_flags(now: u64, nodes: &[NodeReport], workers: &[WorkerInfo], jobs: &[JobStatus]) -> Vec<Flag> {
    let general = |w: &WorkerInfo| w.eligible && w.availability == Availability::Ready && w.exclusive.is_empty();
    let waiting: Vec<&JobStatus> = jobs
        .iter()
        .filter(|j| j.state == JobState::Queued && !j.waits_on_cache_key())
        .filter(|j| now.saturating_sub(j.attempt.created_at_ms) >= MINUTE_MS)
        .collect();
    let mut flags = Vec::new();
    for idle in nodes {
        let Some(worker) = workers.iter().find(|w| w.id == idle.id) else {
            continue;
        };
        let idle_for = idle.idle_ms.unwrap_or(0);
        if idle_for < 30 * MINUTE_MS || !worker.eligible || worker.availability != Availability::Ready {
            continue;
        }
        let bound = nodes.iter().find(|n| {
            general(worker)
                && n.id != idle.id
                && n.reserved_memory_percent.is_some_and(|p| p >= 90)
                && workers.iter().any(|w| w.id == n.id && general(w))
        });
        let fits = waiting
            .iter()
            .flat_map(|j| {
                j.request
                    .arms()
                    .into_iter()
                    .find(|arm| worker.could_fit(&arm.reservation(), arm.platform, &arm.requires, arm.gpus))
            })
            .count();
        let own = waiting.iter().filter(|j| j.request.arches().contains(&worker.platform.arch)).count();
        let other = if general(worker) { waiting.len() - own } else { 0 };
        let mut reasons = Vec::new();
        let mut parts = Vec::new();
        if let Some(n) = bound {
            reasons.push(IdleReason::MemoryBoundElsewhere);
            parts.push(format!(
                "{} binds on memory ({}% reserved)",
                n.hostname,
                n.reserved_memory_percent.unwrap_or(0)
            ));
        }
        if fits > 0 {
            reasons.push(IdleReason::FitsHereNotPlaced);
            parts.push(format!("{fits} {} job(s) wait that fit here and are not placed", idle.arch));
        }
        if other > 0 {
            reasons.push(IdleReason::OtherArchBackedUp);
            let exists = jobs
                .iter()
                .any(|j| j.state == JobState::Queued && j.request.arches().contains(&worker.platform.arch));
            let none_here = if exists { String::new() } else { format!("; no {} job exists", idle.arch) };
            parts.push(format!("{other} job(s) of another arch are queued{none_here}"));
        }
        if reasons.is_empty() {
            continue;
        }
        flags.push(Flag {
            kind: FlagKind::IdleNode,
            reasons,
            node: Some(idle.hostname.clone()),
            cache_key: None,
            message: format!("{} has been idle for {} min while {}", idle.hostname, idle_for / MINUTE_MS, parts.join(", ")),
        });
    }
    flags
}

pub fn build(
    now: u64,
    workers: &WorkersResponse,
    queue: &QueueResponse,
    pool: &PoolStatus,
    cache: Option<&CacheStatus>,
    jobs: &[JobStatus],
) -> PoolReport {
    let mut nodes: Vec<NodeReport> = workers.workers.iter().map(|w| node(now, w, workers, pool, jobs)).collect();
    nodes.sort_by(|a, b| (&a.hostname, &a.id).cmp(&(&b.hostname, &b.id)));

    let mut per_arch: BTreeMap<String, ArchJobs> = ["amd64", "arm64"]
        .into_iter()
        .map(|arch| (arch.to_string(), ArchJobs::default()))
        .collect();
    for job in jobs {
        let unplaced = job.state == JobState::Queued && !job.request.alternatives.is_empty();
        let arch = if unplaced { "any" } else { job.request.platform.arch.as_str() };
        let entry = per_arch.entry(arch.to_string()).or_default();
        if job.state == JobState::Queued {
            entry.queued_now += 1;
        } else if job.state.is_outstanding() {
            entry.running_now += 1;
        }
        for (counts, window) in [(&mut entry.last_15m, 15 * MINUTE_MS), (&mut entry.last_hour, HOUR_MS)] {
            let floor = now.saturating_sub(window);
            counts.submitted += u32::from(job.attempt.created_at_ms >= floor);
            counts.started += u32::from(job.attempt.started_at_ms.is_some_and(|at| at >= floor));
            counts.finished += u32::from(job.attempt.finished_at_ms.is_some_and(|at| at >= floor));
        }
    }

    let mut flags = idle_flags(now, &nodes, &workers.workers, jobs);
    flags.extend(queue.cache_chains.iter().filter(|c| c.is_long()).map(|c| Flag {
        kind: FlagKind::CacheKeyChain,
        node: None,
        cache_key: Some(c.cache_key.clone()),
        reasons: Vec::new(),
        message: c.describe(),
    }));

    let cache_keys = cache.map_or_else(Vec::new, |c| {
        c.keys
            .iter()
            .filter(|k| k.destroy_started_ms.is_some() || k.copies.iter().any(|copy| copy.doomed))
            .map(|k| CacheRemoval {
                key: k.key.clone(),
                started_ms: k.destroy_started_ms,
                nodes: k
                    .copies
                    .iter()
                    .map(|copy| copy.node.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            })
            .collect()
    });

    PoolReport {
        schema: 1,
        observed_at_ms: now,
        nodes,
        passes: PassReport {
            last_ms: pool.pass_duration_ms,
            held: queue.held.clone(),
            slow: queue.slow_passes.clone(),
            slow_pass: queue.slow_pass.clone(),
        },
        queue: QueueReport {
            queued: queue.queued,
            outstanding: queue.outstanding,
            oldest_pending_age_ms: pool.oldest_pending_age_ms,
            states: pool.queue.clone(),
            profiles: queue.profiles.clone(),
            cache_chains: queue.cache_chains.clone(),
        },
        waits: WaitReport {
            queue_wait_ms_hour: pool.queue_wait_ms_hour.clone(),
            queue_wait_ms_day: pool.queue_wait_ms_day.clone(),
            run_time_ms_hour: pool.run_time_ms_hour.clone(),
            run_time_ms_day: pool.run_time_ms_day.clone(),
        },
        leftovers: LeftoverReport {
            cache_volumes: cache.map_or_else(Vec::new, |c| c.leftovers.clone()),
            containers: jobs
                .iter()
                .filter_map(|j| {
                    Some(ContainerLeftover {
                        job: j.id,
                        worker: j.attempt.worker_id.clone(),
                        note: j.attempt.leftover_note.clone()?,
                    })
                })
                .collect(),
            reapable: workers.reapable.clone(),
        },
        pending_removals: RemovalReport {
            stuck_container_removals_now: pool.stuck_removals,
            cache_keys,
        },
        jobs: per_arch,
        flags,
        unavailable: REPORT_FIELDS
            .iter()
            .filter(|field| !pool.report_fields.iter().any(|sent| sent == *field))
            .map(|field| format!("{field}: this coordinator is too old to send it"))
            .collect(),
    }
}

fn answered<T>(section: &str, reply: Result<T, DepotError>, unavailable: &mut Vec<String>) -> Option<T> {
    reply.map_err(|e| unavailable.push(format!("{section}: {}", e.message))).ok()
}

pub async fn collect(client: &dyn DepotClient) -> Result<PoolReport, DepotError> {
    const MAX_PAGES: usize = 20;
    let (workers, queue, pool) = (client.workers().await, client.queue().await, client.pool_status().await);
    if let (Err(e), Err(_), Err(_)) = (&workers, &queue, &pool) {
        return Err(e.clone());
    }
    let own_jobs_only = pool.as_ref().is_err_and(|e| e.code == ErrorCode::PermissionDenied);
    let mut unavailable = Vec::new();
    let workers = answered("workers", workers, &mut unavailable);
    if let Some(stale) = workers.as_ref().filter(|w| !w.backend_healthy) {
        unavailable.push(format!(
            "workers: the list is from the last good pass, {}",
            stale.backend_error.as_deref().unwrap_or("the manager does not answer")
        ));
    }
    let queue = answered("queue", queue, &mut unavailable);
    let pool = answered("status", pool, &mut unavailable);
    let cache = answered("cache", client.cache_status().await, &mut unavailable);
    let now = pool
        .as_ref()
        .map(|p| p.observed_at_ms)
        .or(queue.as_ref().map(|q| q.observed_at_ms))
        .or(workers.as_ref().map(|w| w.observed_at_ms))
        .unwrap_or_default();
    let workers = workers.unwrap_or_default();
    let queue = queue.unwrap_or_default();
    let pool = pool.unwrap_or_else(|| PoolStatus {
        report_fields: REPORT_FIELDS.iter().map(|f| (*f).to_string()).collect(),
        ..PoolStatus::default()
    });
    let floor = now.saturating_sub(HOUR_MS + queue.queue_timeout_seconds.saturating_mul(1000));
    let mut jobs: Vec<JobStatus> = Vec::new();
    let mut every_job_read = true;
    let mut cursor = None;
    for page_number in 1.. {
        let page = client
            .list(&ListQuery {
                cursor,
                limit: Some(MAX_LIST_LIMIT),
                ..ListQuery::default()
            })
            .await;
        let Some(page) = answered("jobs", page, &mut unavailable) else {
            every_job_read = false;
            break;
        };
        let reached_floor = page.jobs.last().is_none_or(|j| j.attempt.created_at_ms < floor);
        jobs.extend(page.jobs);
        match page.next_cursor {
            Some(next) if !reached_floor && page_number < MAX_PAGES => cursor = Some(next),
            Some(_) if !reached_floor => {
                unavailable.push(format!("jobs: only the newest {} were read", jobs.len()));
                break;
            }
            _ => break,
        }
    }
    if every_job_read {
        let running = client
            .list(&ListQuery {
                state: Some(JobState::Running),
                limit: Some(MAX_LIST_LIMIT),
                ..ListQuery::default()
            })
            .await;
        let running = answered("jobs", running, &mut unavailable);
        every_job_read = running.is_some();
        let known: BTreeSet<JobId> = jobs.iter().map(|j| j.id).collect();
        jobs.extend(running.into_iter().flat_map(|page| page.jobs).filter(|j| !known.contains(&j.id)));
    }
    if own_jobs_only {
        unavailable.push("jobs: only your own are listed without an operator token, so no node is judged idle".into());
        unavailable.push("leftovers: the cache volumes need an operator token".into());
    }
    let mut report = build(now, &workers, &queue, &pool, cache.as_ref(), &jobs);
    if own_jobs_only || !every_job_read {
        report.flags.retain(|f| f.kind != FlagKind::IdleNode);
        for node in &mut report.nodes {
            node.idle_ms = None;
        }
    }
    report.unavailable.extend(unavailable);
    Ok(report)
}

impl PoolReport {
    pub fn lines(&self) -> Vec<String> {
        let percent = |p: Option<u32>| p.map_or_else(|| "?".to_string(), |p| format!("{p}%"));
        let mut lines: Vec<String> = self.flags.iter().map(|f| format!("flag: {}", f.message)).collect();
        for n in &self.nodes {
            lines.push(format!(
                "{:<16} {:<6} reserved cpu {} mem {}  measured {}  idle {}",
                n.hostname,
                n.arch,
                percent(n.reserved_cpu_percent),
                percent(n.reserved_memory_percent),
                n.measured.map_or_else(
                    || "unknown".to_string(),
                    |m| format!("cpu {}% io {}% mem {}%", m.cpu_pct, m.io_pct, m.memory_pct)
                ),
                match n.idle_ms {
                    Some(ms) => format!("{} min", ms / MINUTE_MS),
                    None if n.running_jobs > 0 || n.reserved.is_some_and(|r| r != ResourceRequest::default()) => "no".to_string(),
                    None => "?".to_string(),
                },
            ));
        }
        lines.push(format!(
            "{} queued, {} running or starting, last pass {}",
            self.queue.queued,
            self.queue.outstanding,
            self.passes.last_ms.map_or_else(|| "not yet".to_string(), |ms| format!("{ms}ms"))
        ));
        lines.extend(self.unavailable.iter().map(|u| format!("not read: {u}")));
        lines
    }
}
