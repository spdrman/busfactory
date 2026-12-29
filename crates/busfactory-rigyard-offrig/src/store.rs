use std::path::Path;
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

const TABLE: &str = "
    CREATE TABLE IF NOT EXISTS owner (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        generation INTEGER NOT NULL
    );
    INSERT OR IGNORE INTO owner (id, generation) VALUES (1, 1);
    CREATE TABLE IF NOT EXISTS handles (
        attempt_id TEXT PRIMARY KEY,
        job_id TEXT NOT NULL,
        generation INTEGER NOT NULL,
        state TEXT NOT NULL,
        intent_ms INTEGER NOT NULL,
        wrapper_pid INTEGER,
        client_pid INTEGER,
        heartbeat_ms INTEGER,
        cancel_requested_ms INTEGER,
        deadline_kill INTEGER NOT NULL DEFAULT 0,
        started_ms INTEGER
    );
";

struct Row {
    job_id: Uuid,
    generation: u64,
    state: State,
    wrapper_pid: Option<u32>,
    client_pid: Option<u32>,
    heartbeat_ms: Option<u64>,
    cancel_requested_ms: Option<u64>,
    deadline_kill: bool,
    started_ms: Option<u64>,
    intent_ms: u64,
}

#[cfg(target_os = "linux")]
fn marked_pids(marker: &str) -> Result<Vec<u32>> {
    let me = std::process::id();
    let mut found = Vec::new();
    let entries = std::fs::read_dir("/proc").map_err(|e| Error::Os(e.to_string()))?;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == me {
            continue;
        }
        if let Ok(bytes) = std::fs::read(entry.path().join("cmdline")) {
            if String::from_utf8_lossy(&bytes).contains(marker) {
                found.push(pid);
            }
        }
    }
    Ok(found)
}

#[cfg(not(target_os = "linux"))]
fn marked_pids(marker: &str) -> Result<Vec<u32>> {
    let me = std::process::id();
    let listing = std::process::Command::new("ps")
        .args(["-axo", "pid=,command="])
        .output()
        .map_err(|e| Error::Os(e.to_string()))?;
    Ok(String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter(|line| line.contains(marker))
        .filter_map(|line| line.split_whitespace().next()?.parse::<u32>().ok())
        .filter(|pid| *pid != me)
        .collect())
}

fn deliver(pid: u32, signal: Signal, whole_group: bool) -> Result<()> {
    let target = Pid::from_raw(i32::try_from(pid).map_err(|e| Error::Os(e.to_string()))?);
    let sent = if whole_group {
        killpg(target, signal)
    } else {
        kill(target, signal)
    };
    match sent {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(e) => Err(Error::Os(e.to_string())),
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|e| Error::Os(e.to_string()))?;
        let journal = Journal::open(&dir.join("journal.sqlite"))?;
        let table = Connection::open(dir.join("handles.sqlite"))?;
        table.busy_timeout(Duration::from_secs(5))?;
        table.pragma_update(None, "journal_mode", "WAL")?;
        table.pragma_update(None, "synchronous", "FULL")?;
        table.execute_batch(TABLE)?;
        Ok(Self { journal, table })
    }

    fn fetch(&self, attempt_id: Uuid) -> Result<Row> {
        let raw = self
            .table
            .query_row(
                "SELECT job_id, generation, state, wrapper_pid, client_pid, heartbeat_ms,
                        cancel_requested_ms, deadline_kill, started_ms, intent_ms
                 FROM handles WHERE attempt_id = ?1",
                [attempt_id.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, Option<i64>>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, i64>(9)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            job,
            generation,
            state,
            wrapper,
            client,
            beat,
            cancel,
            deadline,
            started,
            intent,
        )) = raw
        else {
            return Err(Error::Refused(Refusal::UnknownAttempt));
        };
        let pid = |value: Option<i64>| value.and_then(|p| u32::try_from(p).ok());
        let at = |value: Option<i64>| value.map(unms);
        Ok(Row {
            job_id: job
                .parse()
                .map_err(|e: uuid::Error| Error::Os(e.to_string()))?,
            generation: unms(generation),
            state: State::parse(&state)
                .ok_or_else(|| Error::Os(format!("state {state} is not known")))?,
            wrapper_pid: pid(wrapper),
            client_pid: pid(client),
            heartbeat_ms: at(beat),
            cancel_requested_ms: at(cancel),
            deadline_kill: deadline != 0,
            started_ms: at(started),
            intent_ms: unms(intent),
        })
    }

    pub fn generation(&self) -> Result<u64> {
        let value: i64 =
            self.table
                .query_row("SELECT generation FROM owner WHERE id = 1", [], |r| {
                    r.get(0)
                })?;
        Ok(unms(value))
    }

    pub fn fence(&mut self) -> Result<u64> {
        self.table.execute(
            "UPDATE owner SET generation = generation + 1 WHERE id = 1",
            [],
        )?;
        self.generation()
    }

    pub fn begin(
        &mut self,
        job_id: Uuid,
        attempt_id: Uuid,
        intent: &DispatchIntent,
    ) -> Result<StartTicket> {
        let earlier = self.journal.attempts(job_id)?;
        for attempt in &earlier {
            let receipts = self.journal.receipts(attempt.attempt_id)?;
            if receipts
                .iter()
                .any(|receipt| receipt.outcome.class == OutcomeClass::Unknown)
            {
                return Err(Error::Refused(Refusal::PriorUnknown));
            }
        }
        if earlier
            .iter()
            .any(|attempt| attempt.phase != AttemptPhase::Closed)
        {
            return Err(Error::Refused(Refusal::OpenAttempt));
        }
        if self.journal.cancel_requested_ms(job_id)?.is_some() {
            return Err(Error::Refused(Refusal::JobCancelled));
        }
        self.journal.record_intent(job_id, attempt_id, intent)?;
        let generation = self.generation()?;
        self.table.execute(
            "INSERT INTO handles (attempt_id, job_id, generation, state, intent_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                attempt_id.to_string(),
                job_id.to_string(),
                ms(generation),
                State::IntentPersisted.as_str(),
                ms(intent.recorded_ms)
            ],
        )?;
        Ok(StartTicket {
            attempt_id,
            generation,
        })
    }

    pub fn adopt(&mut self, attempt_id: Uuid) -> Result<StartTicket> {
        let attempt = self.journal.attempt(attempt_id)?;
        if attempt.phase == AttemptPhase::IntentWritten {
            let generation = self.generation()?;
            self.table.execute(
                "INSERT OR IGNORE INTO handles (attempt_id, job_id, generation, state, intent_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    attempt_id.to_string(),
                    attempt.job_id.to_string(),
                    ms(generation),
                    State::IntentPersisted.as_str(),
                    ms(attempt.intent.recorded_ms)
                ],
            )?;
        }
        let row = self.fetch(attempt_id)?;
        Ok(StartTicket {
            attempt_id,
            generation: row.generation,
        })
    }

    pub fn claim(&mut self, ticket: &StartTicket, wrapper_pid: u32, now_ms: u64) -> Result<()> {
        let id = ticket.attempt_id.to_string();
        self.table.execute_batch("BEGIN IMMEDIATE")?;
        let done = (|| -> Result<()> {
            let db = &self.table;
            let found: Option<(i64, String)> = db
                .query_row(
                    "SELECT generation, state FROM handles WHERE attempt_id = ?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((generation, state)) = found else {
                return Err(Error::Refused(Refusal::UnknownAttempt));
            };
            let state = State::parse(&state)
                .ok_or_else(|| Error::Os(format!("state {state} is not known")))?;
            if matches!(
                state,
                State::Finished | State::CancelConfirmed | State::Unknown
            ) {
                return Err(Error::Refused(Refusal::AttemptClosed));
            }
            let owner: i64 =
                db.query_row("SELECT generation FROM owner WHERE id = 1", [], |r| {
                    r.get(0)
                })?;
            if ticket.generation != unms(generation) || ticket.generation != unms(owner) {
                return Err(Error::Refused(Refusal::StaleGeneration));
            }
            if state != State::IntentPersisted {
                return Err(Error::Refused(Refusal::AlreadyStarted));
            }
            next(state, Event::Claim)?;
            db.execute(
                "UPDATE handles SET state = ?1, wrapper_pid = ?2, heartbeat_ms = ?3 WHERE attempt_id = ?4",
                params![State::Launched.as_str(), wrapper_pid, ms(now_ms), id],
            )?;
            Ok(())
        })();
        if done.is_ok() {
            self.table.execute_batch("COMMIT")?;
        } else {
            let _ = self.table.execute_batch("ROLLBACK");
        }
        done
    }

    pub fn record_spawn(&mut self, attempt_id: Uuid, client_pid: u32, now_ms: u64) -> Result<()> {
        let row = self.fetch(attempt_id)?;
        self.table.execute(
            "UPDATE handles SET client_pid = ?1 WHERE attempt_id = ?2",
            params![client_pid, attempt_id.to_string()],
        )?;
        let handle = format!(
            "wrapper={} client={} marker={}",
            row.wrapper_pid.unwrap_or(0),
            client_pid,
            attempt_id
        );
        self.journal.confirm_launch(
            attempt_id,
            &LaunchFacts {
                launched_ms: now_ms,
                handle: Some(handle),
                image_digest: None,
                applied_limits: None,
            },
        )?;
        Ok(())
    }

    pub fn observe(&mut self, attempt_id: Uuid, event: Event, now_ms: u64) -> Result<State> {
        let beat = matches!(event, Event::RunStart | Event::Output | Event::Tick);
        let (cancel, deadline) = match event {
            Event::Cancel { deadline } => (Some(ms(now_ms)), deadline),
            _ => (None, false),
        };
        let started = matches!(event, Event::RunStart).then(|| ms(now_ms));
        loop {
            let row = self.fetch(attempt_id)?;
            let to = next(row.state, event)?;
            let changed = self.table.execute(
                "UPDATE handles SET state = ?1,
                     heartbeat_ms = CASE WHEN ?2 THEN ?3 ELSE heartbeat_ms END,
                     cancel_requested_ms = COALESCE(cancel_requested_ms, ?4),
                     deadline_kill = MAX(deadline_kill, ?5),
                     started_ms = COALESCE(started_ms, ?6)
                 WHERE attempt_id = ?7 AND state = ?8",
                params![
                    to.as_str(),
                    beat,
                    ms(now_ms),
                    cancel,
                    deadline,
                    started,
                    attempt_id.to_string(),
                    row.state.as_str()
                ],
            )?;
            if changed == 1 {
                return Ok(to);
            }
        }
    }

    pub fn settle(&mut self, attempt_id: Uuid, now_ms: u64, outcome: Outcome) -> Result<Receipt> {
        let row = self.fetch(attempt_id)?;
        let attempt = self.journal.attempt(attempt_id)?;
        let evidence = Evidence {
            started_ms: row.started_ms,
            ended_ms: (outcome.class != OutcomeClass::Unknown).then_some(now_ms),
            outcome,
            usage: Usage::default(),
            artifacts: Artifacts::default(),
            logs: Vec::new(),
        };
        evidence.validate(
            attempt.intent.target.kind,
            attempt.phase == AttemptPhase::LaunchConfirmed,
        )?;
        next(row.state, Event::Settled(evidence.outcome.class))?;
        let receipt = match self.journal.close(attempt_id, now_ms, &evidence) {
            Err(busfactory_rigyard_journal::Error::State(_))
                if self.journal.attempt(attempt_id)?.phase == AttemptPhase::Closed =>
            {
                self.journal.receipts(attempt_id)?.pop().ok_or_else(|| {
                    Error::Os(format!("attempt {attempt_id} is closed without a receipt"))
                })?
            }
            closed => closed?,
        };
        self.observe(attempt_id, Event::Settled(receipt.outcome.class), now_ms)?;
        Ok(receipt)
    }

    pub fn reject_before_launch(
        &mut self,
        attempt_id: Uuid,
        now_ms: u64,
        message: &str,
    ) -> Result<Receipt> {
        self.settle(
            attempt_id,
            now_ms,
            Outcome {
                class: OutcomeClass::Rejected,
                unknown_reason: None,
                end_evidence: EndEvidence::None,
                command_exit_code: None,
                signal: None,
                raw_exit: None,
                oom: Default::default(),
                error_code: None,
                message: Some(message.into()),
            },
        )
    }

    pub fn status(&self, attempt_id: Uuid) -> Result<AttemptStatus> {
        let row = self.fetch(attempt_id)?;
        let attempt = self.journal.attempt(attempt_id)?;
        let last_class = self
            .journal
            .receipts(attempt_id)?
            .pop()
            .map(|receipt| receipt.outcome.class);
        let marked = marked_pids(&attempt_id.to_string())?;
        let alive = |pid: Option<u32>| pid.is_some_and(|p| marked.contains(&p));
        Ok(AttemptStatus {
            attempt_id,
            job_id: row.job_id,
            state: row.state,
            generation: row.generation,
            held: attempt.held,
            last_class,
            verdict: last_class.map(Verdict::of),
            wrapper_pid: row.wrapper_pid,
            client_pid: row.client_pid,
            heartbeat_ms: row.heartbeat_ms,
            cancel_requested_ms: row.cancel_requested_ms,
            wrapper_alive: alive(row.wrapper_pid),
            client_alive: alive(row.client_pid),
        })
    }

    pub fn kill(&mut self, attempt_id: Uuid, now_ms: u64) -> Result<Killed> {
        let row = self.fetch(attempt_id)?;
        match row.state {
            State::Finished | State::CancelConfirmed => return Ok(Killed::AlreadyEnded),
            State::IntentPersisted => {
                self.reject_before_launch(
                    attempt_id,
                    now_ms,
                    "cancelled before the wrapper claimed the attempt",
                )?;
                return Ok(Killed::NothingLocal);
            }
            _ => {}
        }
        self.journal.request_cancel(row.job_id, now_ms)?;
        self.observe(attempt_id, Event::Cancel { deadline: false }, now_ms)?;
        let status = self.status(attempt_id)?;
        if let (true, Some(pid)) = (status.wrapper_alive, row.wrapper_pid) {
            deliver(pid, Signal::SIGTERM, false)?;
            return Ok(Killed::WrapperAsked);
        }
        if let (true, Some(pid)) = (status.client_alive, row.client_pid) {
            deliver(pid, Signal::SIGKILL, true)?;
            return Ok(Killed::ClientGroupKilled);
        }
        Ok(Killed::NothingLocal)
    }

    pub fn reconcile_lost(&mut self, now_ms: u64, stale_ms: u64) -> Result<Vec<Uuid>> {
        let ids: Vec<String> = {
            let mut statement = self.table.prepare(
                "SELECT attempt_id FROM handles
                 WHERE state IN ('intent_persisted', 'launched', 'started', 'running', 'cancel_requested')
                 ORDER BY attempt_id",
            )?;
            let rows = statement.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut handled = Vec::new();
        for id in ids {
            let attempt_id: Uuid = id
                .parse()
                .map_err(|e: uuid::Error| Error::Os(e.to_string()))?;
            let row = self.fetch(attempt_id)?;
            let settled = if row.state == State::IntentPersisted {
                if now_ms.saturating_sub(row.intent_ms) < stale_ms {
                    continue;
                }
                self.reject_before_launch(
                    attempt_id,
                    now_ms,
                    "the wrapper never claimed this attempt",
                )
            } else {
                let fresh = row
                    .heartbeat_ms
                    .is_some_and(|beat| now_ms.saturating_sub(beat) < stale_ms);
                if fresh && self.status(attempt_id)?.wrapper_alive {
                    continue;
                }
                self.settle(
                    attempt_id,
                    now_ms,
                    Outcome {
                        message: Some(
                            "the wrapper stopped answering, so the client and the remote command are unproven"
                                .into(),
                        ),
                        ..Outcome::unknown(UnknownReason::ClientLost)
                    },
                )
            };
            match settled {
                Ok(_) => handled.push(attempt_id),
                Err(Error::Illegal(_)) => {}
                Err(other) => return Err(other),
            }
        }
        Ok(handled)
    }

    pub fn reconcile(
        &mut self,
        attempt_id: Uuid,
        answer: ProbeAnswer,
        now_ms: u64,
    ) -> Result<State> {
        let row = self.fetch(attempt_id)?;
        let attempt = self.journal.attempt(attempt_id)?;
        let user_cancel = row.cancel_requested_ms.is_some() && !row.deadline_kill;
        let event = match answer {
            ProbeAnswer::Gone => Event::ProbeGone {
                cancel_requested: user_cancel,
            },
            ProbeAnswer::Present => Event::ProbePresent,
            ProbeAnswer::Unreachable => Event::ProbeUnreachable,
        };
        let to = next(row.state, event)?;
        if answer != ProbeAnswer::Gone {
            return Ok(to);
        }
        if attempt.held {
            let (class, message) = if row.deadline_kill {
                (
                    OutcomeClass::TimedOut,
                    "the deadline passed, and the rig shows no process carrying the marker; the command's own result was not observed",
                )
            } else if user_cancel {
                (
                    OutcomeClass::Cancelled,
                    "a stop was requested, and the rig shows no process carrying the marker; the command's own result was not observed",
                )
            } else {
                (
                    OutcomeClass::InfrastructureFailed,
                    "the rig shows no process carrying the marker; the result was lost and the command may or may not have run",
                )
            };
            let evidence = Evidence {
                started_ms: row.started_ms,
                ended_ms: None,
                outcome: Outcome {
                    class,
                    unknown_reason: None,
                    end_evidence: EndEvidence::RemoteAck,
                    command_exit_code: None,
                    signal: None,
                    raw_exit: None,
                    oom: Default::default(),
                    error_code: None,
                    message: Some(message.into()),
                },
                usage: Usage::default(),
                artifacts: Artifacts::default(),
                logs: Vec::new(),
            };
            self.journal.resolve(attempt_id, now_ms, &evidence)?;
        }
        self.observe(attempt_id, event, now_ms)
    }

    pub fn quarantined(&self) -> Result<Vec<Quarantined>> {
        let mut out = Vec::new();
        for job_id in self.journal.held_jobs()? {
            for attempt in self
                .journal
                .attempts(job_id)?
                .into_iter()
                .filter(|attempt| attempt.held)
            {
                out.push(Quarantined {
                    attempt_id: attempt.attempt_id,
                    job_id,
                    reservation_id: attempt.intent.reservation_id,
                    target: attempt.intent.target.name,
                });
            }
        }
        Ok(out)
    }

    pub fn holds_reservation(&self, attempt_id: Uuid) -> Result<bool> {
        let attempt = self.journal.attempt(attempt_id)?;
        Ok(attempt.phase != AttemptPhase::Closed || attempt.held)
    }
}
