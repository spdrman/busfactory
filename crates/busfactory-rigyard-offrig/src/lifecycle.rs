use busfactory_rigyard_journal::classify::{classify_offrig, AttemptContext, RunReport};
use busfactory_rigyard_journal::schema::{
    EndEvidence, ExitSource, OomEvidence, Outcome, OutcomeClass, RawExit, UnknownReason,
};
use serde::Serialize;
use uuid::Uuid;

pub const PROBE_COMPLETE: &str = "RIGYARD-PROBE-COMPLETE";
pub const PRE_START_PROVEN: [&str; 2] = ["config_error", "daemon_unreachable"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    IntentPersisted,
    Launched,
    Started,
    Running,
    CancelRequested,
    Finished,
    CancelConfirmed,
    Unknown,
}

impl State {
    pub const ALL: [Self; 8] = [
        Self::IntentPersisted,
        Self::Launched,
        Self::Started,
        Self::Running,
        Self::CancelRequested,
        Self::Finished,
        Self::CancelConfirmed,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntentPersisted => "intent_persisted",
            Self::Launched => "launched",
            Self::Started => "started",
            Self::Running => "running",
            Self::CancelRequested => "cancel_requested",
            Self::Finished => "finished",
            Self::CancelConfirmed => "cancel_confirmed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }

    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Launched | Self::Started | Self::Running | Self::CancelRequested
        )
    }

    pub fn is_ended(self) -> bool {
        matches!(self, Self::Finished | Self::CancelConfirmed | Self::Unknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Claim,
    RunStart,
    Output,
    Tick,
    Cancel { deadline: bool },
    Settled(OutcomeClass),
    Lost,
    ProbeGone { cancel_requested: bool },
    ProbePresent,
    ProbeUnreachable,
}

#[derive(Debug, thiserror::Error)]
#[error("{event:?} is not allowed while the attempt is {from:?}")]
pub struct Illegal {
    pub from: State,
    pub event: Event,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Finished,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildEnd {
    Exited(i32),
    Signaled(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminal {
    RunComplete {
        exit_code: Option<i32>,
        signal: Option<i32>,
        error_code: Option<String>,
    },
    Error {
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub run_start: bool,
    pub terminal: Option<Terminal>,
    pub child: ChildEnd,
    pub cancel_requested: bool,
    pub deadline_kill: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeAnswer {
    Gone,
    Present,
    Unreachable,
}

pub fn next(from: State, _event: Event) -> Result<State, Illegal> {
    Ok(from)
}

impl Verdict {
    pub fn of(_class: OutcomeClass) -> Self {
        Self::Unknown
    }
}

pub fn judge(_seen: &Seen) -> Outcome {
    Outcome::unknown(UnknownReason::CrashRecovery)
}

pub fn probe_answer(_listing: &str, _attempt_id: Uuid) -> ProbeAnswer {
    ProbeAnswer::Gone
}
