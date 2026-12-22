//! The `/v1` HTTP API bodies. A failed call's body is [`crate::DevqError`].
//!
//! | Method and path | Request | Response |
//! |---|---|---|
//! | `GET /v1/health` | | [`HealthResponse`] |
//! | `PUT /v1/snapshots/{digest}` | manifest and tar.zst | [`StageResponse`] |
//! | `HEAD /v1/snapshots/{digest}` | | 200 or 404 |
//! | `POST /v1/jobs` | [`crate::JobRequest`] | [`SubmitResponse`] |
//! | `GET /v1/jobs` | [`ListQuery`] as query | [`ListPage`] |
//! | `GET /v1/jobs/{id}` | | [`crate::JobStatus`] |
//! | `GET /v1/jobs/{id}/wait?timeout_ms=` | | [`WaitResponse`] |
//! | `GET /v1/jobs/{id}/logs?cursor=&max_bytes=` | | [`LogPage`] |
//! | `POST /v1/jobs/{id}/cancel` | | [`CancelResponse`] |
//! | `POST /v1/jobs/{id}/retry` | [`RetryRequest`] | [`RetryResponse`] |
//! | `GET /v1/jobs/{id}/artifacts` | | [`ArtifactList`] |
//! | `GET /v1/jobs/{id}/artifacts/{artifact}` | | the bytes |
//! | `GET /v1/workers` | | [`WorkersResponse`] |

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::Image;
use crate::id::{AttemptId, JobId};
use crate::job::JobStatus;
use crate::report::LogChunk;
use crate::resources::ResourceRequest;
use crate::state::JobState;
use crate::worker::{Availability, Platform, WorkerInfo};

pub const API_VERSION: &str = "v1";
/// The longest one wait request blocks. Longer waits are repeated requests.
pub const MAX_WAIT_MS: u64 = 30_000;
pub const MAX_WAIT_JOBS: usize = 64;
pub const DEFAULT_LIST_LIMIT: u32 = 50;
pub const MAX_LIST_LIMIT: u32 = 500;
pub const MAX_LOG_PAGE_BYTES: u32 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HealthResponse {
    pub pool: String,
    pub api_version: String,
    pub backend_healthy: bool,
    pub backend_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StageResponse {
    pub digest: String,
    pub already_present: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubmitResponse {
    pub job_id: JobId,
    pub attempt_id: AttemptId,
    pub state: JobState,
    pub snapshot: Option<String>,
    /// The idempotency key had been used for this same request; nothing new was created.
    pub deduplicated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default)]
    pub state: Option<JobState>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<JobId>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListPage {
    pub jobs: Vec<JobStatus>,
    pub next_cursor: Option<JobId>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<WorkerInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitResponse {
    pub job: JobStatus,
    /// [`JobState::is_settled`]. `false` means the wait expired; the job goes on.
    pub terminal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitManyResponse {
    pub jobs: Vec<WaitResponse>,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobEvent {
    State { job: Box<JobStatus> },
    Log { job: JobId, chunk: LogChunk },
    End { job: JobId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogPage {
    pub chunks: Vec<LogChunk>,
    /// Pass this back to get what follows. Starts at 0.
    pub next_cursor: u64,
    /// The attempt is over and nothing follows.
    pub eof: bool,
    /// Output was dropped to stay inside the log limit.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CancelResponse {
    pub job_id: JobId,
    /// `cancel_requested` until the stop is confirmed.
    pub state: JobState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetryRequest {
    /// Needed when the previous outcome is unknown: the command may already have had effects.
    #[serde(default)]
    pub acknowledge_unknown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetryResponse {
    pub job_id: JobId,
    pub attempt_id: AttemptId,
    pub attempt_number: u32,
    pub previous_attempt_id: AttemptId,
    pub previous_outcome_unknown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactInfo {
    /// What to ask for; not a path on any machine.
    pub id: String,
    /// Relative path under the job's working directory.
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactList {
    pub artifacts: Vec<ArtifactInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImagesResponse {
    pub images: BTreeMap<String, Image>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveryResponse {
    pub pool: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkersResponse {
    pub workers: Vec<WorkerInfo>,
    pub observed_at_ms: u64,
    /// `false` means the list is stale or empty because the manager could not be asked.
    pub backend_healthy: bool,
    pub backend_error: Option<String>,
    #[serde(default)]
    pub gone: Vec<GoneNode>,
    #[serde(default)]
    pub pool_now: ResourceRequest,
    #[serde(default)]
    pub pool_peak_24h: ResourceRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GoneNode {
    pub id: String,
    pub hostname: String,
    pub platform: Platform,
    pub last_seen_ms: u64,
    pub last_state: Availability,
    pub total: ResourceRequest,
}

impl GoneNode {
    pub fn describe(&self) -> String {
        let minutes = self.last_seen_ms / 60_000 % (24 * 60);
        format!(
            "{}  gone since {:02}:{:02}Z (no longer in the swarm)",
            self.hostname,
            minutes / 60,
            minutes % 60
        )
    }
}

fn span(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

fn label(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Spread {
    pub count: u32,
    pub p50: u64,
    pub p95: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkerUse {
    pub id: String,
    pub hostname: String,
    pub capacity: ResourceRequest,
    pub reserved: Option<ResourceRequest>,
    pub binds_first: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PoolStatus {
    pub observed_at_ms: u64,
    pub queue: BTreeMap<String, u32>,
    pub oldest_pending_age_ms: Option<u64>,
    pub queue_wait_ms_hour: Spread,
    pub queue_wait_ms_day: Spread,
    pub run_time_ms_hour: Spread,
    pub run_time_ms_day: Spread,
    pub cancelled_before_start_day: u32,
    pub stuck_removals: u64,
    pub pass_duration_ms: Option<u64>,
    pub memory_peak_percent_of_reserved_day: Spread,
    pub workers: Vec<WorkerUse>,
}

impl PoolStatus {
    pub fn render(&self) -> String {
        let timed = |name: &str, hour: &Spread, day: &Spread| {
            format!(
                "{name:<15} 1h p50 {} p95 {} (n={}), 24h p50 {} p95 {} (n={})",
                span(hour.p50),
                span(hour.p95),
                hour.count,
                span(day.p50),
                span(day.p95),
                day.count
            )
        };
        let queue = if self.queue.is_empty() {
            "empty".to_string()
        } else {
            self.queue
                .iter()
                .map(|(state, n)| format!("{state} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut lines = vec![
            format!("{:<15} {queue}", "queue"),
            format!(
                "{} {}",
                "oldest pending",
                self.oldest_pending_age_ms
                    .map_or_else(|| "none".to_string(), span)
            ),
            timed("queue wait", &self.queue_wait_ms_hour, &self.queue_wait_ms_day),
            timed("run time", &self.run_time_ms_hour, &self.run_time_ms_day),
            format!(
                "cancelled before start (24h) {}",
                self.cancelled_before_start_day
            ),
            format!("stuck removals {}", self.stuck_removals),
            format!(
                "last pass {}",
                self.pass_duration_ms
                    .map_or_else(|| "not yet".to_string(), |ms| format!("{ms}ms"))
            ),
            format!(
                "memory peak p50 {}% p95 {}% of reserved (24h, n={})",
                self.memory_peak_percent_of_reserved_day.p50,
                self.memory_peak_percent_of_reserved_day.p95,
                self.memory_peak_percent_of_reserved_day.count
            ),
        ];
        for w in &self.workers {
            lines.push(format!(
                "{:<20} {} cpu, {:.1} GiB  reserved {}  binds first {}",
                w.hostname,
                w.capacity.nano_cpus as f64 / 1e9,
                w.capacity.memory_bytes as f64 / f64::from(1u32 << 30),
                w.reserved.map_or_else(
                    || "unknown".to_string(),
                    |r| format!(
                        "{} cpu, {:.1} GiB",
                        r.nano_cpus as f64 / 1e9,
                        r.memory_bytes as f64 / f64::from(1u32 << 30)
                    )
                ),
                w.binds_first.as_deref().unwrap_or("nothing")
            ));
        }
        lines.join("\n")
    }

    pub fn prometheus(&self) -> String {
        let mut out = Vec::new();
        for (state, n) in &self.queue {
            out.push(format!("devq_queue_jobs{{state=\"{}\"}} {n}", label(state)));
        }
        if let Some(age) = self.oldest_pending_age_ms {
            out.push(format!("devq_oldest_pending_age_seconds {}", age / 1000));
        }
        for (metric, window, spread) in [
            ("devq_queue_wait_seconds", "hour", &self.queue_wait_ms_hour),
            ("devq_queue_wait_seconds", "day", &self.queue_wait_ms_day),
            ("devq_run_seconds", "hour", &self.run_time_ms_hour),
            ("devq_run_seconds", "day", &self.run_time_ms_day),
        ] {
            for (quantile, ms) in [("0.5", spread.p50), ("0.95", spread.p95)] {
                out.push(format!(
                    "{metric}{{window=\"{window}\",quantile=\"{quantile}\"}} {}",
                    ms / 1000
                ));
            }
        }
        out.push(format!(
            "devq_cancelled_before_start_day {}",
            self.cancelled_before_start_day
        ));
        out.push(format!("devq_stuck_removals_total {}", self.stuck_removals));
        if let Some(ms) = self.pass_duration_ms {
            out.push(format!("devq_pass_duration_seconds {}", ms as f64 / 1000.0));
        }
        for (quantile, percent) in [
            ("0.5", self.memory_peak_percent_of_reserved_day.p50),
            ("0.95", self.memory_peak_percent_of_reserved_day.p95),
        ] {
            out.push(format!(
                "devq_memory_peak_percent_of_reserved{{quantile=\"{quantile}\"}} {percent}"
            ));
        }
        for w in &self.workers {
            let name = label(&w.hostname);
            out.push(format!(
                "devq_worker_capacity_cpus{{worker=\"{name}\"}} {}",
                w.capacity.nano_cpus as f64 / 1e9
            ));
            out.push(format!(
                "devq_worker_capacity_memory_bytes{{worker=\"{name}\"}} {}",
                w.capacity.memory_bytes
            ));
            if let Some(r) = w.reserved {
                out.push(format!(
                    "devq_worker_reserved_cpus{{worker=\"{name}\"}} {}",
                    r.nano_cpus as f64 / 1e9
                ));
                out.push(format!(
                    "devq_worker_reserved_memory_bytes{{worker=\"{name}\"}} {}",
                    r.memory_bytes
                ));
            }
        }
        out.push(String::new());
        out.join("\n")
    }
}
