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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::DevqConfig;
use crate::id::{AttemptId, JobId};
use crate::job::JobStatus;
use crate::report::LogChunk;
use crate::request::JobRequest;
use crate::state::JobState;
use crate::worker::{Availability, WorkerInfo};

pub const API_VERSION: &str = "v1";
/// The longest one wait request blocks. Longer waits are repeated requests.
pub const MAX_WAIT_MS: u64 = 30_000;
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileQueue {
    pub profile: String,
    pub queued: u32,
    pub oldest_wait_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueResponse {
    pub queued: u32,
    pub outstanding: u32,
    pub accepted_limit: u32,
    pub per_project_limit: u32,
    pub queue_timeout_seconds: u64,
    pub startable_within_timeout: u32,
    pub profiles: Vec<ProfileQueue>,
    pub head_reason: Option<String>,
    pub observed_at_ms: u64,
}

impl QueueResponse {
    pub fn build(
        config: &DevqConfig,
        workers: &[WorkerInfo],
        queued: &[JobStatus],
        outstanding: usize,
        now: u64,
    ) -> Self {
        let mut queued: Vec<&JobStatus> = queued.iter().collect();
        queued.sort_by_key(|j| std::cmp::Reverse(j.request.priority));
        let mut profiles: Vec<ProfileQueue> = Vec::new();
        for job in &queued {
            let name = job.request.profile.as_deref().unwrap_or("custom");
            let waited = now.saturating_sub(job.attempt.created_at_ms);
            match profiles.iter_mut().find(|p| p.profile == name) {
                Some(p) => {
                    p.queued += 1;
                    p.oldest_wait_ms = p.oldest_wait_ms.max(waited);
                }
                None => profiles.push(ProfileQueue {
                    profile: name.to_string(),
                    queued: 1,
                    oldest_wait_ms: waited,
                }),
            }
        }
        profiles.sort_by(|a, b| a.profile.cmp(&b.profile));
        let timeout = config.limits.queue_timeout_seconds;
        let startable = if queued.is_empty() {
            0
        } else {
            let count = queued.len() as u64;
            let mean = |pick: fn(&JobRequest) -> u64| {
                (queued.iter().map(|j| pick(&j.request)).sum::<u64>() / count).max(1)
            };
            let cpu = mean(|r| r.resources.nano_cpus);
            let memory = mean(|r| r.resources.memory_bytes);
            let waves = 1 + timeout / mean(|r| r.execution_timeout_seconds);
            let slots: u64 = workers
                .iter()
                .filter(|w| w.eligible && w.availability == Availability::Ready)
                .map(|w| (w.total.nano_cpus / cpu).min(w.total.memory_bytes / memory))
                .sum();
            u32::try_from(slots.saturating_mul(waves)).unwrap_or(u32::MAX)
        };
        Self {
            queued: queued.len() as u32,
            outstanding: outstanding as u32,
            accepted_limit: config.pool.max_accepted_jobs,
            per_project_limit: config.pool.max_jobs_per_project,
            queue_timeout_seconds: timeout,
            startable_within_timeout: startable,
            profiles,
            head_reason: queued.first().and_then(|j| j.reason.clone()),
            observed_at_ms: now,
        }
    }

    pub fn warning(&self) -> Option<String> {
        (self.queued > self.startable_within_timeout).then(|| {
            format!(
                "{} jobs are queued and the pool can start about {} of them within the queue timeout of {} minutes, so the rest will time out waiting: add capacity, raise limits.queue_timeout_seconds or hold submissions",
                self.queued,
                self.startable_within_timeout,
                self.queue_timeout_seconds / 60
            )
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkersResponse {
    pub workers: Vec<WorkerInfo>,
    pub observed_at_ms: u64,
    /// `false` means the list is stale or empty because the manager could not be asked.
    pub backend_healthy: bool,
    pub backend_error: Option<String>,
}
