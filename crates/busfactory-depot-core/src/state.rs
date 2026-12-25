//! The lifecycle (spec section 3.4). A [`PassengerState`] belongs to one trip; a passenger shows the state
//! of its latest trip, and a retry is a new trip starting at `queued`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PassengerState {
    Staging,
    Queued,
    Submitted,
    PendingCapacity,
    Starting,
    Running,
    Collecting,
    Succeeded,
    Failed,
    CancelRequested,
    Cancelled,
    TimedOut,
    InfrastructureFailed,
    Unschedulable,
    OutcomeUnknown,
}

impl PassengerState {
    pub const ALL: [Self; 15] = [
        Self::Staging,
        Self::Queued,
        Self::Submitted,
        Self::PendingCapacity,
        Self::Starting,
        Self::Running,
        Self::Collecting,
        Self::Succeeded,
        Self::Failed,
        Self::CancelRequested,
        Self::Cancelled,
        Self::TimedOut,
        Self::InfrastructureFailed,
        Self::Unschedulable,
        Self::OutcomeUnknown,
    ];

    /// Nothing will ever change this trip again.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::Failed
                | Self::Cancelled
                | Self::TimedOut
                | Self::InfrastructureFailed
                | Self::Unschedulable
        )
    }

    /// A waiter should return and a retry may be asked for. Adds `outcome_unknown`, which
    /// reconciliation can still resolve but which nobody should keep blocking on.
    pub fn is_settled(self) -> bool {
        self.is_terminal() || self == Self::OutcomeUnknown
    }

    /// Whether a Swarm service exists or may exist for this trip, which is what the
    /// outstanding-service ceiling counts.
    pub fn is_outstanding(self) -> bool {
        matches!(
            self,
            Self::Submitted
                | Self::PendingCapacity
                | Self::Starting
                | Self::Running
                | Self::Collecting
                | Self::CancelRequested
                | Self::OutcomeUnknown
        )
    }

    /// The transition table. `succeeded` and `failed` are reachable only through `collecting`,
    /// so a result is never reported before it was collected.
    pub fn can_become(self, next: Self) -> bool {
        use PassengerState as S;
        if self == next || self.is_terminal() {
            return false;
        }
        // Any nonterminal state can be cancelled, time out or hit an infrastructure failure.
        if matches!(next, S::TimedOut | S::InfrastructureFailed) {
            return true;
        }
        if next == S::CancelRequested {
            return self != S::OutcomeUnknown;
        }
        match self {
            S::Staging => matches!(next, S::Queued | S::Unschedulable),
            S::Queued => matches!(next, S::Submitted | S::Unschedulable),
            // Polling can miss steps: a task may finish between two looks.
            S::Submitted | S::PendingCapacity | S::Starting => matches!(
                next,
                S::PendingCapacity
                    | S::Starting
                    | S::Running
                    | S::Collecting
                    | S::Unschedulable
                    | S::OutcomeUnknown
            ),
            S::Running => matches!(next, S::Collecting | S::OutcomeUnknown),
            S::Collecting => matches!(next, S::Succeeded | S::Failed | S::OutcomeUnknown),
            // Best effort until verified: the command may have finished first.
            S::CancelRequested => matches!(next, S::Cancelled | S::Collecting | S::OutcomeUnknown),
            S::OutcomeUnknown => matches!(next, S::Running | S::Collecting | S::Cancelled),
            S::Succeeded
            | S::Failed
            | S::Cancelled
            | S::TimedOut
            | S::InfrastructureFailed
            | S::Unschedulable => false,
        }
    }

    /// The wire name, e.g. `pending_capacity`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Staging => "staging",
            Self::Queued => "queued",
            Self::Submitted => "submitted",
            Self::PendingCapacity => "pending_capacity",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Collecting => "collecting",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::CancelRequested => "cancel_requested",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::InfrastructureFailed => "infrastructure_failed",
            Self::Unschedulable => "unschedulable",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

impl std::str::FromStr for PassengerState {
    type Err = crate::DepotError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or_else(|| {
                crate::DepotError::new(
                    crate::ErrorCode::InvalidArgument,
                    format!(
                        "unknown state {s:?}; one of: {}",
                        Self::ALL.map(Self::as_str).join(", ")
                    ),
                )
            })
    }
}
