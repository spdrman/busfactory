//! A job as every client sees it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::id::{AttemptId, JobId};
use crate::outcome::JobOutcome;
use crate::request::JobRequest;
use crate::state::JobState;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptStatus {
    pub id: AttemptId,
    /// 1 for the first attempt.
    pub number: u32,
    pub state: JobState,
    pub worker_id: Option<String>,
    pub created_at_ms: u64,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub outcome: Option<JobOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_usec: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobStatus {
    pub id: JobId,
    /// The state of `attempt`, the latest one.
    pub state: JobState,
    /// Why it is where it is, in words, e.g. why it is still pending.
    pub reason: Option<String>,
    pub attempt: AttemptStatus,
    pub request: JobRequest,
    pub principal: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}
