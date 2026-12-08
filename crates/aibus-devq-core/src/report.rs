//! The runner protocol (#416, #417): what a worker is told to do and what it sends back.
//!
//! The runner calls these, under `{RUNNER_API}/{attempt}`, with its attempt's bearer token:
//!
//! | Method and path | Request | Response |
//! |---|---|---|
//! | `GET /manifest` | | [`RunnerManifest`] |
//! | `GET /snapshot/manifest` | | [`crate::snapshot::SnapshotManifest`] |
//! | `GET /snapshot/archive` | | the tar.zst bytes |
//! | `POST /logs` | a JSON array of [`LogChunk`] | |
//! | `POST /report` | [`FinalReport`] | |

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::ArtifactInfo;
use crate::error::ErrorCode;
use crate::id::{AttemptId, JobId};
use crate::outcome::{JobOutcome, OomEvidence, OutcomeKind};
use crate::request::ArtifactPattern;

/// Where the runner finds its job-scoped credential (a Swarm secret, never argv or env).
pub const TOKEN_SECRET_PATH: &str = "/run/secrets/devq-token";
/// The CA that signed the coordinator's certificate. When it is there it is the only one trusted.
pub const CA_SECRET_PATH: &str = "/run/secrets/devq-ca";
/// The environment the coordinator sets on a service. None of it is secret, and the command never
/// sees it.
pub const URL_ENV: &str = "DEVQ_COORDINATOR_URL";
pub const ATTEMPT_ENV: &str = "DEVQ_ATTEMPT_ID";
/// The prefix of the runner's endpoints.
pub const RUNNER_API: &str = "/v1/runner/attempts";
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
    /// The kernel killed something in the container for memory, read from the cgroup. The manager
    /// only ever sees exit 137, and nothing when a child died and the command went on.
    #[serde(default)]
    pub oom_killed: bool,
    /// Why the command did not run to its end, in the runner's words.
    #[serde(default)]
    pub message: Option<String>,
}

impl FinalReport {
    /// What this report says happened to the attempt.
    pub fn outcome(&self) -> JobOutcome {
        let clean_exit =
            self.termination == Termination::Exited && self.command_exit_code == Some(0);
        let (outcome, error_code) = match self.termination {
            Termination::Exited if clean_exit && self.missing_artifacts.is_empty() => {
                (OutcomeKind::Succeeded, None)
            }
            Termination::Exited if clean_exit => {
                (OutcomeKind::CommandFailed, Some(ErrorCode::ArtifactMissing))
            }
            Termination::Exited | Termination::Signalled => (
                OutcomeKind::CommandFailed,
                self.oom_killed.then_some(ErrorCode::OutOfMemory),
            ),
            Termination::SpawnFailed => (OutcomeKind::CommandFailed, Some(ErrorCode::InvalidArgv)),
            Termination::TimedOut => (OutcomeKind::TimedOut, Some(ErrorCode::ExecutionTimeout)),
            Termination::Cancelled => (OutcomeKind::Cancelled, None),
            Termination::SnapshotInvalid => (
                OutcomeKind::InfrastructureFailed,
                Some(ErrorCode::SnapshotInvalid),
            ),
        };
        JobOutcome {
            outcome,
            command_exit_code: self.command_exit_code,
            error_code,
            message: self
                .message
                .clone()
                .or_else(|| self.signal.map(|s| format!("ended by signal {s}"))),
            oom: if self.oom_killed {
                OomEvidence::Proven
            } else {
                OomEvidence::None
            },
        }
    }
}
