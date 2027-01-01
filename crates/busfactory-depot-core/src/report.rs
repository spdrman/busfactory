//! The runner protocol (#416, #417): what a bus is told to do and what it sends back.
//!
//! The runner calls these, under `{RUNNER_API}/{trip}`, with its trip's bearer token:
//!
//! | Method and path | Request | Response |
//! |---|---|---|
//! | `GET /manifest` | | [`PassengerManifest`] |
//! | `GET /luggage/manifest` | | [`crate::luggage::LuggageManifest`] |
//! | `GET /luggage/archive` | | the tar.zst bytes |
//! | `POST /logs` | a JSON array of [`LogChunk`] | |
//! | `PUT /parcels/{sha256}` | the file's bytes (#417) | |
//! | `POST /report` | [`FinalReport`] | |
//!
//! Logs and parcels go first, the report last. All of them can be sent again: a chunk number or a
//! digest that is already stored changes nothing, and so does the same report.

use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::api::{ParcelCount, ParcelInfo};
use crate::error::{DepotError, ErrorCode};
use crate::id::{TicketId, TripId};
use crate::outcome::{OomEvidence, OutcomeKind, PassengerOutcome};
use crate::request::ParcelPattern;

/// Where the runner finds its passenger-scoped credential (a Swarm secret, never argv or env).
pub const TOKEN_SECRET_PATH: &str = "/run/secrets/depot-token";
/// The CA that signed the coordinator's certificate. When it is there it is the only one trusted.
pub const CA_SECRET_PATH: &str = "/run/secrets/depot-ca";
/// The environment the coordinator sets on a service. None of it is secret, and the command never
/// sees it.
pub const URL_ENV: &str = "DEPOT_COORDINATOR_URL";
pub const TRIP_ENV: &str = "DEPOT_TRIP_ID";
/// The prefix of the runner's endpoints.
pub const RUNNER_API: &str = "/v1/runner/trips";
/// The most files one trip may bring back.
pub const MAX_PARCEL_FILES: usize = 1000;
/// Where the runner binary sits in a bus image.
pub const RUNNER_PATH: &str = "/usr/local/bin/depot-runner";
pub const PROTOCOL_HEADER: &str = "depot-protocol";
pub const PROTOCOL_VERSION: u32 = 3;
pub const REPORT_LINE_PREFIX: &str = "depot-report ";
pub const DEFAULT_REPORT_RETRY_SECONDS: u64 = 1800;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PassengerManifest {
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub argv: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub luggage: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_luggage: BTreeMap<String, String>,
    pub execution_timeout_seconds: u64,
    pub parcels: Vec<ParcelPattern>,
    pub max_log_bytes: u64,
    pub max_parcel_bytes: u64,
    #[serde(default = "default_report_retry_seconds")]
    pub report_retry_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_stall_seconds: Option<u64>,
}

fn default_report_retry_seconds() -> u64 {
    DEFAULT_REPORT_RETRY_SECONDS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogAck {
    pub stored_seq: u64,
}

fn sign(token: &str, json: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    mac.update(json.as_bytes());
    mac
}

pub fn report_line(token: &str, report: &FinalReport) -> String {
    let json = serde_json::to_string(report).unwrap_or_default();
    let tag: String = sign(token, &json)
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{REPORT_LINE_PREFIX}{tag} {json}")
}

pub fn verify_report_line(token: &str, line: &str) -> Option<FinalReport> {
    let (tag, json) = line
        .trim_end()
        .strip_prefix(REPORT_LINE_PREFIX)?
        .split_once(' ')?;
    let tag: Option<Vec<u8>> = (tag.len() % 2 == 0 && tag.is_ascii())
        .then(|| {
            (0..tag.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&tag[i..i + 2], 16).ok())
                .collect()
        })
        .flatten();
    sign(token, json).verify_slice(&tag?).ok()?;
    serde_json::from_str(json).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogChunk {
    /// Starts at 1 and grows by one per chunk of a trip, across both streams.
    pub seq: u64,
    pub stream: LogStream,
    /// Text; bytes that are not UTF-8 are replaced. Untrusted data from the passenger.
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
    MemoryStarved,
    Cancelled,
    LuggageInvalid,
    SpawnFailed,
}

/// Sent once, before the runner exits. No report means no success, whatever the container's code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FinalReport {
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub termination: Termination,
    pub command_exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    /// The last chunk sent, so a gap is visible.
    pub last_log_seq: u64,
    pub logs_truncated: bool,
    pub parcels: Vec<ParcelInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parcel_counts: Vec<ParcelCount>,
    /// Required patterns that matched nothing.
    pub missing_parcels: Vec<String>,
    /// The kernel killed something in the container for memory, read from the cgroup. The manager
    /// only ever sees exit 137, and nothing when a child died and the command went on.
    #[serde(default)]
    pub oom_killed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_anon_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_stall_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refault_bytes: Option<u64>,
    /// Why the command did not run to its end, in the runner's words.
    #[serde(default)]
    pub message: Option<String>,
    /// Why some of what matched could not be brought back, which is not the same as the command
    /// never writing it.
    #[serde(default)]
    pub collection_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<crate::cache::CacheReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<KeepReport>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeepStart {
    Cold,
    Warm,
    Repaired,
    Wiped,
}

impl KeepStart {
    pub fn as_str(self) -> &'static str {
        match self {
            KeepStart::Cold => "cold",
            KeepStart::Warm => "warm",
            KeepStart::Repaired => "repaired",
            KeepStart::Wiped => "wiped",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeepReport {
    pub start: KeepStart,
    pub generation: u32,
    #[serde(default)]
    pub bytes: u64,
}

/// Whether a file, named relative to the passenger's working directory with `/`, matches a parcel
/// pattern. `*` stays inside one directory, `**` crosses them, and the pattern is anchored at the
/// working directory. The runner picks files with this and the coordinator checks with it.
pub fn parcel_matcher(glob: &str) -> Result<impl Fn(&str) -> bool, DepotError> {
    let bad = |e: ignore::Error| {
        DepotError::new(
            ErrorCode::InvalidArgument,
            format!("parcel pattern {glob:?}: {e}"),
        )
    };
    let mut builder = ignore::overrides::OverrideBuilder::new(".");
    let anchored = glob.strip_prefix("./").unwrap_or(glob);
    builder.add(&format!("/{anchored}")).map_err(bad)?;
    let overrides = builder.build().map_err(bad)?;
    Ok(move |name: &str| overrides.matched(name, false).is_whitelist())
}

impl FinalReport {
    /// What this report says happened to the trip.
    pub fn outcome(&self) -> PassengerOutcome {
        let clean_exit =
            self.termination == Termination::Exited && self.command_exit_code == Some(0);
        let (outcome, error_code) = match self.termination {
            Termination::Exited if clean_exit && self.missing_parcels.is_empty() => {
                (OutcomeKind::Succeeded, None)
            }
            Termination::Exited if clean_exit && self.collection_error.is_some() => (
                OutcomeKind::InfrastructureFailed,
                Some(ErrorCode::ParcelMissing),
            ),
            Termination::Exited if clean_exit => {
                (OutcomeKind::CommandFailed, Some(ErrorCode::ParcelMissing))
            }
            Termination::Exited | Termination::Signalled => (
                OutcomeKind::CommandFailed,
                self.oom_killed.then_some(ErrorCode::OutOfMemory),
            ),
            Termination::SpawnFailed => (OutcomeKind::CommandFailed, Some(ErrorCode::InvalidArgv)),
            Termination::TimedOut => (OutcomeKind::TimedOut, Some(ErrorCode::ExecutionTimeout)),
            Termination::MemoryStarved => {
                (OutcomeKind::CommandFailed, Some(ErrorCode::OutOfMemory))
            }
            Termination::Cancelled => (OutcomeKind::Cancelled, None),
            Termination::LuggageInvalid => (
                OutcomeKind::InfrastructureFailed,
                Some(ErrorCode::LuggageInvalid),
            ),
        };
        PassengerOutcome {
            outcome,
            command_exit_code: self.command_exit_code,
            error_code,
            message: self
                .message
                .clone()
                .or_else(|| self.collection_error.clone())
                .or_else(|| self.signal.map(|s| format!("ended by signal {s}"))),
            oom: if self.oom_killed {
                OomEvidence::Proven
            } else if self.termination == Termination::MemoryStarved {
                OomEvidence::Suspected
            } else {
                OomEvidence::None
            },
        }
    }
}
