use std::path::Path;
use std::process::Command;
use std::time::Duration;

use busfactory_rigyard_journal::journal::{ms, unms, Journal};
use busfactory_rigyard_journal::schema::{
    Artifacts, AttemptPhase, DispatchIntent, EndEvidence, Evidence, LaunchFacts, Outcome,
    OutcomeClass, Receipt, UnknownReason, Usage,
};
use nix::errno::Errno;
use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use uuid::Uuid;

use crate::lifecycle::{next, Event, Illegal, ProbeAnswer, State, Verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownAttempt,
    StaleGeneration,
    AlreadyStarted,
    AttemptClosed,
    PriorUnknown,
    OpenAttempt,
    JobCancelled,
}

impl Refusal {
    pub const ALL: [Self; 7] = [
        Self::UnknownAttempt,
        Self::StaleGeneration,
        Self::AlreadyStarted,
        Self::AttemptClosed,
        Self::PriorUnknown,
        Self::OpenAttempt,
        Self::JobCancelled,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::UnknownAttempt => "unknown_attempt",
            Self::StaleGeneration => "stale_generation",
            Self::AlreadyStarted => "already_started",
            Self::AttemptClosed => "attempt_closed",
            Self::PriorUnknown => "prior_unknown",
            Self::OpenAttempt => "open_attempt",
            Self::JobCancelled => "job_cancelled",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("journal: {0}")]
    Journal(#[from] busfactory_rigyard_journal::Error),
    #[error("handle table: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("os: {0}")]
    Os(String),
    #[error("refused: {}", .0.name())]
    Refused(Refusal),
    #[error("{0}")]
    Illegal(#[from] Illegal),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartTicket {
    pub attempt_id: Uuid,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AttemptStatus {
    pub attempt_id: Uuid,
    pub job_id: Uuid,
    pub state: State,
    pub generation: u64,
    pub held: bool,
    pub last_class: Option<OutcomeClass>,
    pub verdict: Option<Verdict>,
    pub wrapper_pid: Option<u32>,
    pub client_pid: Option<u32>,
    pub heartbeat_ms: Option<u64>,
    pub cancel_requested_ms: Option<u64>,
    pub wrapper_alive: bool,
    pub client_alive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Killed {
    AlreadyEnded,
    NothingLocal,
    WrapperAsked,
    ClientGroupKilled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Quarantined {
    pub attempt_id: Uuid,
    pub job_id: Uuid,
    pub reservation_id: Option<String>,
    pub target: String,
}

pub struct Store {
    pub journal: Journal,
    table: Connection,
}

impl Store {
    pub fn open(_dir: &Path) -> Result<Self> {
        todo!()
    }

    pub fn begin(
        &mut self,
        _job_id: Uuid,
        _attempt_id: Uuid,
        _intent: &DispatchIntent,
    ) -> Result<StartTicket> {
        todo!()
    }

    pub fn generation(&self) -> Result<u64> {
        todo!()
    }

    pub fn fence(&mut self) -> Result<u64> {
        todo!()
    }

    pub fn claim(&mut self, _ticket: &StartTicket, _wrapper_pid: u32, _now_ms: u64) -> Result<()> {
        todo!()
    }

    pub fn record_spawn(
        &mut self,
        _attempt_id: Uuid,
        _client_pid: u32,
        _now_ms: u64,
    ) -> Result<()> {
        todo!()
    }

    pub fn observe(&mut self, _attempt_id: Uuid, _event: Event, _now_ms: u64) -> Result<State> {
        todo!()
    }

    pub fn settle(
        &mut self,
        _attempt_id: Uuid,
        _now_ms: u64,
        _outcome: Outcome,
    ) -> Result<Receipt> {
        todo!()
    }

    pub fn reject_before_launch(
        &mut self,
        _attempt_id: Uuid,
        _now_ms: u64,
        _message: &str,
    ) -> Result<Receipt> {
        todo!()
    }

    pub fn status(&self, _attempt_id: Uuid) -> Result<AttemptStatus> {
        todo!()
    }

    pub fn kill(&mut self, _attempt_id: Uuid, _now_ms: u64) -> Result<Killed> {
        todo!()
    }

    pub fn reconcile_lost(&mut self, _now_ms: u64, _stale_ms: u64) -> Result<Vec<Uuid>> {
        todo!()
    }

    pub fn reconcile(
        &mut self,
        _attempt_id: Uuid,
        _answer: ProbeAnswer,
        _now_ms: u64,
    ) -> Result<State> {
        todo!()
    }

    pub fn quarantined(&self) -> Result<Vec<Quarantined>> {
        todo!()
    }

    pub fn holds_reservation(&self, _attempt_id: Uuid) -> Result<bool> {
        todo!()
    }
}
