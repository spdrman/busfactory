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

use std::collections::BTreeMap;

use crate::id::{AttemptId, JobId};
use crate::job::JobStatus;
use crate::report::LogChunk;
use crate::resources::ResourceRequest;
use crate::state::JobState;
use crate::worker::{Availability, Platform, WorkerInfo};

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
        String::new()
    }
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
        String::new()
    }

    pub fn prometheus(&self) -> String {
        String::new()
    }
}
