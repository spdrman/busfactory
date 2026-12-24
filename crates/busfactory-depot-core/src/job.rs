//! A job as every client sees it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::id::{AttemptId, JobId};
use crate::outcome::JobOutcome;
use crate::request::JobRequest;
use crate::state::JobState;
use crate::worker::{Availability, Platform};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    Cpu {
        wanted_nano_cpus: u64,
        free_nano_cpus: u64,
    },
    Memory {
        wanted_bytes: u64,
        free_bytes: u64,
    },
    Disk {
        wanted_bytes: u64,
        free_bytes: u64,
    },
    Platform {
        wanted: Platform,
        node: Platform,
    },
    NotEligible,
    NotReady {
        availability: Availability,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeFit {
    pub worker: String,
    pub blockers: Vec<Blocker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<NodeScore>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeScore {
    pub room_permille: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_busy_pct: Option<u32>,
    pub total_permille: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Placement {
    pub queue_position: Option<u32>,
    pub nodes: Vec<NodeFit>,
}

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
    pub peak_anon_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freed_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leftover_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_start: Option<crate::report::KeepStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_memory_bytes: Option<u64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
}

impl JobStatus {
    pub fn waits_on_cache_key(&self) -> bool {
        self.request.cache_key.is_some()
            && self
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("waits for job ") && r.contains(" on cache key "))
    }
}
