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

pub fn next(from: State, event: Event) -> Result<State, Illegal> {
    use State as S;
    let to = match (from, event) {
        (S::IntentPersisted, Event::Claim) => S::Launched,
        (S::IntentPersisted, Event::Settled(OutcomeClass::Rejected)) => S::Finished,
        (S::Launched, Event::RunStart) => S::Started,
        (S::Launched, Event::Output | Event::Tick) => S::Launched,
        (S::Started, Event::Output | Event::Tick) => S::Running,
        (S::Running, Event::Output | Event::Tick) => S::Running,
        (S::CancelRequested, Event::Output | Event::Tick | Event::RunStart) => S::CancelRequested,
        (S::Launched | S::Started | S::Running | S::CancelRequested, Event::Cancel { .. }) => {
            S::CancelRequested
        }
        (state, Event::Settled(class)) if state.is_open() => match class {
            OutcomeClass::Cancelled => S::CancelConfirmed,
            OutcomeClass::Unknown => S::Unknown,
            _ => S::Finished,
        },
        (state, Event::Lost) if state.is_open() => S::Unknown,
        (S::Unknown, Event::Cancel { .. } | Event::Lost) => S::Unknown,
        (S::Unknown, Event::ProbeGone { cancel_requested }) => {
            if cancel_requested {
                S::CancelConfirmed
            } else {
                S::Finished
            }
        }
        (S::Unknown, Event::ProbePresent | Event::ProbeUnreachable) => S::Unknown,
        (from, event) => return Err(Illegal { from, event }),
    };
    Ok(to)
}

impl Verdict {
    pub fn of(class: OutcomeClass) -> Self {
        match class {
            OutcomeClass::Succeeded => Self::Finished,
            OutcomeClass::Cancelled => Self::Cancelled,
            OutcomeClass::Unknown => Self::Unknown,
            OutcomeClass::CommandFailed
            | OutcomeClass::TimedOut
            | OutcomeClass::Rejected
            | OutcomeClass::InfrastructureFailed => Self::Failed,
        }
    }
}

pub fn judge(seen: &Seen) -> Outcome {
    let unknown = |reason: UnknownReason, message: &str, error_code: Option<String>| Outcome {
        error_code,
        message: Some(message.into()),
        ..Outcome::unknown(reason)
    };
    match (&seen.terminal, seen.child) {
        (
            Some(Terminal::RunComplete {
                exit_code,
                signal,
                error_code,
            }),
            child,
        ) => {
            let process_code = match child {
                ChildEnd::Exited(code) => Some(code),
                ChildEnd::Signaled(_) => *exit_code,
            };
            let Some(code) = process_code.and_then(|code| u8::try_from(code).ok()) else {
                return unknown(
                    UnknownReason::BareCodeWithoutProof,
                    "the report carries no usable exit code",
                    error_code.clone(),
                );
            };
            let report = RunReport {
                error_code: error_code.clone(),
                command_exit_code: *exit_code,
                signal: *signal,
            };
            let context = AttemptContext {
                launch_confirmed: true,
                cancel_requested: seen.cancel_requested,
                deadline_kill: seen.deadline_kill,
            };
            let verdict = classify_offrig(code, EndEvidence::RuntimeReport, Some(&report), context);
            let class = if seen.deadline_kill && verdict.class == OutcomeClass::Cancelled {
                OutcomeClass::TimedOut
            } else {
                verdict.class
            };
            let never_ran = class == OutcomeClass::Rejected;
            let command_exit_code = match class {
                OutcomeClass::Succeeded => Some(exit_code.unwrap_or(0)),
                OutcomeClass::CommandFailed if signal.is_none() => {
                    Some(exit_code.unwrap_or(i32::from(code)))
                }
                OutcomeClass::Rejected => None,
                _ => *exit_code,
            };
            Outcome {
                class,
                unknown_reason: verdict.unknown_reason,
                end_evidence: if class == OutcomeClass::Unknown {
                    EndEvidence::None
                } else {
                    EndEvidence::RuntimeReport
                },
                command_exit_code,
                signal: if never_ran { None } else { *signal },
                raw_exit: Some(RawExit {
                    source: ExitSource::Offrig,
                    code: i32::from(code),
                }),
                oom: OomEvidence::None,
                error_code: error_code.clone(),
                message: None,
            }
        }
        (Some(Terminal::Error { code }), ChildEnd::Exited(exit))
            if !seen.run_start && PRE_START_PROVEN.contains(&code.as_str()) =>
        {
            Outcome {
                class: OutcomeClass::Rejected,
                unknown_reason: None,
                end_evidence: EndEvidence::RuntimeReport,
                command_exit_code: None,
                signal: None,
                raw_exit: Some(RawExit {
                    source: ExitSource::Offrig,
                    code: exit,
                }),
                oom: OomEvidence::None,
                error_code: Some(code.clone()),
                message: Some("the client failed before it sent the request".into()),
            }
        }
        (Some(Terminal::Error { code }), _) => unknown(
            UnknownReason::ClientLost,
            "the client reported an error after the request may have reached the rig",
            Some(code.clone()),
        ),
        (None, ChildEnd::Exited(code)) => Outcome {
            raw_exit: Some(RawExit {
                source: ExitSource::Offrig,
                code,
            }),
            ..unknown(
                UnknownReason::ReportMissing,
                "the client exited without a terminal event",
                None,
            )
        },
        (None, ChildEnd::Signaled(_)) => unknown(
            UnknownReason::ClientLost,
            "the client was killed before a terminal event",
            None,
        ),
    }
}

pub fn probe_answer(listing: &str, attempt_id: Uuid) -> ProbeAnswer {
    let marker = attempt_id.to_string();
    if !listing.lines().any(|line| line.trim() == PROBE_COMPLETE) {
        ProbeAnswer::Unreachable
    } else if listing
        .lines()
        .any(|line| line.starts_with("pid=") && line.contains(&marker))
    {
        ProbeAnswer::Present
    } else {
        ProbeAnswer::Gone
    }
}
