use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::error::{Error, Result};

pub const MAJOR: u32 = 1;
pub const MINOR: u32 = 0;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct SchemaVersion {
    pub major: u32,
    pub minor: u32,
}

impl SchemaVersion {
    pub const CURRENT: Self = Self {
        major: MAJOR,
        minor: MINOR,
    };

    pub fn check_readable(self) -> Result<()> {
        if self.major == MAJOR {
            Ok(())
        } else {
            Err(Error::UnsupportedSchema {
                found: String::from(self),
                supported: MAJOR,
            })
        }
    }
}

impl From<SchemaVersion> for String {
    fn from(version: SchemaVersion) -> Self {
        format!("{}.{}", version.major, version.minor)
    }
}

impl TryFrom<String> for SchemaVersion {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, String> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u32>().ok())
                .flatten()
        };
        text.split_once('.')
            .and_then(|(major, minor)| Some((number(major)?, number(minor)?)))
            .map(|(major, minor)| Self { major, minor })
            .ok_or_else(|| format!("{text:?} is not a version written major.minor"))
    }
}

#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct Digest(String);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        let hex: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Self(format!("sha256:{hex}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> Self {
        digest.0
    }
}

impl TryFrom<String> for Digest {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, String> {
        let valid = text.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if valid {
            Ok(Self(text))
        } else {
            Err(format!(
                "{text:?} is not sha256: followed by 64 lower case hex digits"
            ))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Person,
    Automation,
    Service,
    Unspecified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Principal {
    pub name: String,
    pub kind: PrincipalKind,
    pub client: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RigTrust {
    pub name: String,
    pub trust_digest: Digest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Trust {
    pub project: String,
    pub project_trust_digest: Option<Digest>,
    pub rig: Option<RigTrust>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandSpec {
    pub argv: Vec<String>,
    pub cwd: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Tree,
    Luggage,
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InputRef {
    pub kind: InputKind,
    pub digest: Option<Digest>,
    pub base_commit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvEntry {
    pub name: String,
    pub value: Option<String>,
    pub redacted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Toolchain {
    pub name: String,
    pub channel: Option<String>,
    pub image_alias: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResourceRequest {
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub disk_bytes: Option<u64>,
    pub pids: Option<u32>,
    pub gpus: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Amd64,
    Arm64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Placement {
    pub platform: Option<Arch>,
    pub requires: Vec<String>,
    pub pinned_target: Option<String>,
    pub allow_fallback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Limits {
    pub queue_timeout_seconds: Option<u64>,
    pub execution_timeout_seconds: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    Normal,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Job {
    pub schema_version: SchemaVersion,
    #[schemars(with = "String")]
    pub job_id: Uuid,
    pub idempotency_key: String,
    pub submitted_ms: u64,
    pub principal: Principal,
    pub trust: Trust,
    pub wave: Option<String>,
    pub lane: Option<String>,
    pub command: CommandSpec,
    pub input: InputRef,
    pub env: Vec<EnvEntry>,
    pub toolchain: Toolchain,
    pub resources: ResourceRequest,
    pub placement: Placement,
    pub limits: Limits,
    pub priority: Priority,
    pub imported_from: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Local,
    Offrig,
    DepotBus,
    Unplaced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Target {
    pub kind: TargetKind,
    pub name: String,
    pub arch: Option<Arch>,
    pub id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostLimit {
    pub scope: String,
    pub generation: u64,
    pub limit_in_force: u32,
    pub running_before: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DispatchIntent {
    pub recorded_ms: u64,
    pub target: Target,
    pub reservation_id: Option<String>,
    pub host_limit: Option<HostLimit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppliedLimits {
    pub memory_max_bytes: Option<u64>,
    pub memory_swap_max_bytes: Option<u64>,
    pub cpu_quota_us: Option<u64>,
    pub cpu_period_us: Option<u64>,
    pub pids_max: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LaunchFacts {
    pub launched_ms: u64,
    pub handle: Option<String>,
    pub image_digest: Option<Digest>,
    pub applied_limits: Option<AppliedLimits>,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AttemptPhase {
    IntentWritten,
    LaunchConfirmed,
    Closed,
}

impl AttemptPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntentWritten => "intent_written",
            Self::LaunchConfirmed => "launch_confirmed",
            Self::Closed => "closed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::IntentWritten, Self::LaunchConfirmed, Self::Closed]
            .into_iter()
            .find(|phase| phase.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attempt {
    pub schema_version: SchemaVersion,
    #[schemars(with = "String")]
    pub attempt_id: Uuid,
    #[schemars(with = "String")]
    pub job_id: Uuid,
    pub number: u32,
    pub phase: AttemptPhase,
    pub intent: DispatchIntent,
    pub launch: Option<LaunchFacts>,
    pub closed_ms: Option<u64>,
    pub held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeClass {
    Succeeded,
    CommandFailed,
    Cancelled,
    TimedOut,
    Rejected,
    InfrastructureFailed,
    Unknown,
}

impl OutcomeClass {
    pub const ALL: [Self; 7] = [
        Self::Succeeded,
        Self::CommandFailed,
        Self::Cancelled,
        Self::TimedOut,
        Self::Rejected,
        Self::InfrastructureFailed,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::CommandFailed => "command_failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Rejected => "rejected",
            Self::InfrastructureFailed => "infrastructure_failed",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndEvidence {
    None,
    LocalChildReaped,
    RuntimeReport,
    RemoteAck,
    ImportedRecord,
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    CrashRecovery,
    AmbiguousReservedCode,
    BareCodeWithoutProof,
    DispatchAmbiguous,
    ClientLost,
    ReportMissing,
    ImportedUnknown,
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OomEvidence {
    #[default]
    None,
    Suspected,
    Proven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExitSource {
    DepotWrapper,
    Offrig,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RawExit {
    pub source: ExitSource,
    pub code: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outcome {
    pub class: OutcomeClass,
    pub unknown_reason: Option<UnknownReason>,
    pub end_evidence: EndEvidence,
    pub command_exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub raw_exit: Option<RawExit>,
    pub oom: OomEvidence,
    pub error_code: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteBack {
    #[default]
    NotApplicable,
    Applied,
    Conflict,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Artifact {
    pub name: String,
    pub size: u64,
    pub digest: Digest,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Artifacts {
    pub files: Vec<Artifact>,
    pub missing: Vec<String>,
    pub left_out: Vec<String>,
    pub write_back: WriteBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
    Combined,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogDigest {
    pub stream: LogStream,
    pub bytes: u64,
    pub digest: Digest,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    pub peak_memory_bytes: Option<u64>,
    pub cpu_usec: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Timings {
    pub submitted_ms: u64,
    pub intent_ms: u64,
    pub launched_ms: Option<u64>,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub cancel_requested_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Signature {
    pub alg: String,
    pub key_id: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Receipt {
    pub schema_version: SchemaVersion,
    #[schemars(with = "String")]
    pub job_id: Uuid,
    #[schemars(with = "String")]
    pub attempt_id: Uuid,
    pub revision: u32,
    pub previous_digest: Option<Digest>,
    pub created_ms: u64,
    pub target: Target,
    pub launch: Option<LaunchFacts>,
    pub timings: Timings,
    pub outcome: Outcome,
    pub usage: Usage,
    pub artifacts: Artifacts,
    pub logs: Vec<LogDigest>,
    pub digest: Option<Digest>,
    pub signature: Option<Signature>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub outcome: Outcome,
    pub usage: Usage,
    pub artifacts: Artifacts,
    pub logs: Vec<LogDigest>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Dispatching,
    Running,
    Held,
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct JobStatus {
    pub phase: JobPhase,
    pub last_class: Option<OutcomeClass>,
    pub cancel_requested_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub jobs: u32,
    pub attempts: u32,
    pub receipts: u32,
    pub held: u32,
    pub by_class: BTreeMap<String, u32>,
}
