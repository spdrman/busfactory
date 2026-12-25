//! How a trip ended. The structured fields are authoritative; the wrapper exit codes are a
//! convenience for shells and can collide with a command's own codes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

/// Exit codes of `busfactory depot run` and `wait` when there is no command exit code to pass on.
pub mod exit {
    /// Bad arguments, configuration or request.
    pub const VALIDATION: u8 = 201;
    /// The coordinator could not be reached or refused the caller.
    pub const TRANSPORT: u8 = 202;
    pub const CANCELLED: u8 = 203;
    pub const TIMED_OUT: u8 = 204;
    pub const INFRASTRUCTURE: u8 = 205;
    pub const UNSCHEDULABLE: u8 = 206;
    pub const UNKNOWN: u8 = 207;
    /// The action exists on the command line but this build has no body for it.
    pub const NOT_BUILT: u8 = 208;
    /// `wait` gave up first. The passenger goes on; this says nothing about how it will end.
    pub const WAIT_EXPIRED: u8 = 209;
    pub const NO_SESSION: u8 = 210;
    pub const SESSION_BUSY: u8 = 211;
    pub const SESSION_REFUSED: u8 = 212;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Succeeded,
    CommandFailed,
    Cancelled,
    TimedOut,
    InfrastructureFailed,
    Unschedulable,
    Unknown,
}

/// Memory kills cannot always be proven from outside the bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OomEvidence {
    #[default]
    None,
    Suspected,
    Proven,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PassengerOutcome {
    pub outcome: OutcomeKind,
    /// The command's own exit code, when it ran and that is known.
    pub command_exit_code: Option<i32>,
    pub error_code: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub oom: OomEvidence,
}

impl PassengerOutcome {
    pub fn summary(&self) -> String {
        let kind = match (self.outcome, self.command_exit_code) {
            (OutcomeKind::CommandFailed, Some(code)) => return format!("failed (exit {code})"),
            (OutcomeKind::CommandFailed, None) => "failed",
            (OutcomeKind::Succeeded, _) => "succeeded",
            (OutcomeKind::Cancelled, _) => "cancelled",
            (OutcomeKind::TimedOut, _) => "timed_out",
            (OutcomeKind::InfrastructureFailed, _) => "infrastructure_failed",
            (OutcomeKind::Unschedulable, _) => "unschedulable",
            (OutcomeKind::Unknown, _) => "unknown",
        };
        match &self.message {
            Some(message) if self.outcome != OutcomeKind::Succeeded => format!("{kind}: {message}"),
            _ => kind.to_string(),
        }
    }

    /// The process exit status a waiting client should end with.
    pub fn exit_code(&self) -> u8 {
        match self.outcome {
            OutcomeKind::Succeeded => 0,
            // A command that failed never turns into exit 0.
            OutcomeKind::CommandFailed => self
                .command_exit_code
                .and_then(|c| u8::try_from(c).ok())
                .filter(|c| *c != 0)
                .unwrap_or(1),
            OutcomeKind::Cancelled => exit::CANCELLED,
            OutcomeKind::TimedOut => exit::TIMED_OUT,
            OutcomeKind::InfrastructureFailed => exit::INFRASTRUCTURE,
            OutcomeKind::Unschedulable => exit::UNSCHEDULABLE,
            OutcomeKind::Unknown => exit::UNKNOWN,
        }
    }
}
