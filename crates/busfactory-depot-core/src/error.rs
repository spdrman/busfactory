//! Errors with stable codes. The code strings are part of the API: add, never rename.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const RETRY_AFTER_SECONDS: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArgument,
    InvalidArgv,
    InvalidCwd,
    InvalidResourceRequest,
    ResourceCapExceeded,
    UnknownImageAlias,
    UnknownProfile,
    InvalidConfig,
    Unauthenticated,
    PermissionDenied,
    NotFound,
    IdempotencyConflict,
    InvalidState,
    RetryNeedsAcknowledge,
    QuotaExceeded,
    PayloadTooLarge,
    LuggageInvalid,
    LuggageChanged,
    /// The source a retry would need was removed by retention.
    LuggageExpired,
    CoordinatorUnavailable,
    ManagerUnavailable,
    UnsupportedProtocol,
    BackendError,
    ImagePullFailed,
    Unschedulable,
    QueueTimeout,
    ExecutionTimeout,
    OutOfMemory,
    RunnerReportMissing,
    ParcelMissing,
    OutcomeUnknown,
    NotImplemented,
    Internal,
}

impl ErrorCode {
    /// Whether the same call can work later without the caller changing anything. It never
    /// licenses an automatic rerun of a passenger: retries of work are always asked for.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::CoordinatorUnavailable
                | Self::ManagerUnavailable
                | Self::BackendError
                | Self::QuotaExceeded
                | Self::LuggageChanged
        )
    }

    pub fn as_str(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

/// The one error type of the contracts, and the JSON body of a failed API call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{message}")]
pub struct DepotError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    /// Set by the coordinator so a client report can be matched to a server log line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
}

impl DepotError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
            correlation_id: None,
        }
    }
}
