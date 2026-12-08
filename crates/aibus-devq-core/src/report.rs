//! The runner protocol (#416, #417): what a worker is told to do and what it sends back.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::ArtifactInfo;
use crate::id::{AttemptId, JobId};
use crate::request::ArtifactPattern;

/// Where the runner finds its job-scoped credential (a Swarm secret, never argv or env).
pub const TOKEN_SECRET_PATH: &str = "/run/secrets/devq-token";
/// Where the runner binary sits in a worker image.
pub const RUNNER_PATH: &str = "/usr/local/bin/devq-runner";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunnerManifest {
    pub job_id: JobId,
    pub attempt_id: AttemptId,
    pub argv: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub snapshot: Option<String>,
    pub execution_timeout_seconds: u64,
    pub artifacts: Vec<ArtifactPattern>,
    pub max_log_bytes: u64,
    pub max_artifact_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogChunk {
    /// Starts at 1 and grows by one per chunk of an attempt, across both streams.
    pub seq: u64,
    pub stream: LogStream,
    /// Text; bytes that are not UTF-8 are replaced. Untrusted data from the job.
    pub data: String,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    /// The command ran to its own end; see the exit code.
    Exited,
    Signalled,
    TimedOut,
    Cancelled,
    SnapshotInvalid,
    SpawnFailed,
}

/// Sent once, before the runner exits. No report means no success, whatever the container's code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FinalReport {
    pub job_id: JobId,
    pub attempt_id: AttemptId,
    pub termination: Termination,
    pub command_exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    /// The last chunk sent, so a gap is visible.
    pub last_log_seq: u64,
    pub logs_truncated: bool,
    pub artifacts: Vec<ArtifactInfo>,
    /// Required patterns that matched nothing.
    pub missing_artifacts: Vec<String>,
}
