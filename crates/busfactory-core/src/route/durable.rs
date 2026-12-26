//! Durable, busfactory-owned journey state (#289, spec 5.3). A journey of a compiled plan lives in
//! `<root>/<journey id>/`: the pinned `plan.json`, a `lock` and one append-only journal per attempt,
//! `<attempt id>.jsonl`. A journal holds what the host told the route scheduler (`Input`), one record per
//! line, each with an event id (uuid v7), a monotonic sequence number and the time it was written.
//! The route scheduler is deterministic, so replaying the inputs on the pinned plan rebuilds every
//! decision it made. Each record carries the event count and a hash chain over the record itself
//! and the route scheduler events it added, so an edited line (any field of it) or a build that would
//! decide differently is refused on replay instead of trusted.
//!
//! A transition is written and synced before the host sees what it returns, and an input that
//! changes nothing is not written, so asking twice (a recovery that runs again, an approval sent
//! twice) records once. A torn last line is a write nobody was told about, and is cut off.
//!
//! Only busfactory-owned state is here. A vendor session is never claimed restorable: after a restart a
//! vendor CLI stop starts over in a new session, and only once a person agrees. A stop with
//! irreversible side effects that was running at the crash goes to `requires_reconciliation`.
//!
//! Causl is not used for this yet: spec 7.4 asks for its event persistence and snapshot
//! durability to be validated before crash recovery leans on it, and nothing has validated that.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::compile::{content_hash, plan_refusal};
use super::driver_handoff::{self, Context, DriverHandoffError, TransferRecord};
use super::sched::{Action, JourneyState, Outcome, RouteScheduler, Status};
use crate::live;
use crate::persist::fs::{create_private_dir, version_refusal};
use crate::shown::for_a_shell;

pub const JOURNAL_VERSION: u32 = 2;

/// What the host tells a journey. `Begin` opens an attempt and only `Run` writes it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Input {
    Begin {
        journey_id: Uuid,
        attempt_id: Uuid,
        /// The attempt this one retries. Its trace is left as it was.
        previous: Option<Uuid>,
        plan_hash: String,
        /// Consents already delivered in earlier attempts of this journey.
        spent_driver_handoffs: BTreeSet<String>,
    },
    Advance,
    /// Hold the journey to at most `n` stops at once, whatever the plan allows (`--max-parallel`).
    CapParallel {
        n: u32,
    },
    Report {
        stop: String,
        outcome: Outcome,
    },
    Approve {
        stop: String,
        by: String,
    },
    Deny {
        stop: String,
        by: String,
    },
    SetAccount {
        stop: String,
        provider: String,
        account: String,
    },
    Cancel {
        by: String,
    },
    Interrupt,
    Resume,
    Elapsed {
        seconds: u64,
    },
    Reconcile {
        stop: String,
        applied: bool,
        by: String,
    },
    /// A driver handoff consent was used (`Run::deliver` writes it before the bytes are handed over).
    DriverHandoffSpent {
        preview_sha256: String,
    },
}

/// One journal line.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub version: u32,
    pub id: Uuid,
    pub seq: u64,
    pub at_unix_ms: u64,
    pub input: Input,
    /// The route scheduler's event count after this input.
    pub events: u64,
    /// `sha256(previous chain + this record's other fields + the events its input added)`.
    pub chain: String,
}

#[derive(Debug, thiserror::Error)]
pub enum DurableError {
    #[error("the plan was refused: {}", .0.join("; "))]
    Plan(Vec<String>),
    #[error("another busfactory process has journey {0} open")]
    Live(Uuid),
    #[error("{0}")]
    Refused(String),
    #[error("a person has to say whether these happened first: {}", .0.join(", "))]
    NeedsReconciliation(Vec<String>),
    #[error(
        "a {0:?} journey is not retried: only a failed or cancelled one is (resume an interrupted one)"
    )]
    NotRetryable(JourneyState),
    #[error(transparent)]
    DriverHandoff(#[from] DriverHandoffError),
    #[error("{}: {why}", .path.display())]
    Journal { path: PathBuf, why: String },
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn journal_error(path: &Path, why: impl Into<String>) -> DurableError {
    DurableError::Journal {
        path: path.to_owned(),
        why: why.into(),
    }
}

/// Opens `path` without following a symlink, creating it 0600 when `opts` says so, and refuses a
/// file that is not a regular file of ours that only we can read: someone else could have written
/// the approvals in it.
fn open_private(path: &Path, opts: &mut OpenOptions) -> Result<File, DurableError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(journal_error(path, "not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(journal_error(
                path,
                format!("owned by uid {}, not by you", meta.uid()),
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(journal_error(
                path,
                format!(
                    "mode {:o}, want owner-only",
                    meta.permissions().mode() & 0o777
                ),
            ));
        }
    }
    Ok(file)
}

/// The complete lines of a journal, and how many bytes they take. A last line with no newline is
/// a write that never finished, and is not a record.
fn records(path: &Path, file: &mut File) -> Result<(Vec<Record>, u64), DurableError> {
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    let mut out = Vec::new();
    let mut good = 0u64;
    for line in raw.split_inclusive(|b| *b == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        let r: Record = serde_json::from_slice(line)
            .map_err(|e| journal_error(path, format!("line {}: {e}", out.len() + 1)))?;
        if let Some(said) = version_refusal(path, u64::from(r.version), u64::from(JOURNAL_VERSION))
        {
            return Err(DurableError::Refused(said));
        }
        out.push(r);
        good += line.len() as u64;
    }
    Ok((out, good))
}

/// Applies one input to the route scheduler, the same way live and on replay.
pub(super) fn stop(s: &mut RouteScheduler, input: &Input) -> Result<Vec<Action>, String> {
    Ok(match input {
        Input::Begin {
            spent_driver_handoffs,
            ..
        } => {
            s.spent_driver_handoffs
                .extend(spent_driver_handoffs.iter().cloned());
            Vec::new()
        }
        Input::Advance => s.advance(),
        Input::CapParallel { n } => {
            s.cap_parallel(*n);
            Vec::new()
        }
        Input::Report { stop, outcome } => s.report(stop, outcome.clone()).map(|()| Vec::new())?,
        Input::Approve { stop, by } => s.approve(stop, by).map(|()| Vec::new())?,
        Input::Deny { stop, by } => s.deny(stop, by).map(|()| Vec::new())?,
        Input::SetAccount {
            stop,
            provider,
            account,
        } => s.set_account(stop, provider, account),
        Input::Cancel { by } => s.cancel(by),
        Input::Interrupt => {
            s.interrupt();
            Vec::new()
        }
        Input::Resume => {
            s.resume();
            Vec::new()
        }
        Input::Elapsed { seconds } => s.elapsed(*seconds),
        Input::Reconcile { stop, applied, by } => {
            s.reconcile(stop, *applied, by).map(|()| Vec::new())?
        }
        Input::DriverHandoffSpent { preview_sha256 } => {
            s.spent_driver_handoffs.insert(preview_sha256.clone());
            Vec::new()
        }
    })
}

fn chain(
    previous: &str,
    r: &Record,
    s: &RouteScheduler,
    from: usize,
) -> Result<String, DurableError> {
    let head = serde_json::to_string(&(r.id, r.seq, r.at_unix_ms, &r.input, r.events))
        .map_err(io::Error::other)?;
    let added = serde_json::to_string(&s.events()[from..]).map_err(io::Error::other)?;
    Ok(content_hash(&format!("{previous}\n{head}\n{added}")))
}

static PINNED_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[doc(hidden)]
pub fn pin_clock(unix_ms: u64) {
    PINNED_CLOCK.store(unix_ms, std::sync::atomic::Ordering::Relaxed);
}

/// Every attempt of a journey, oldest first. Each one's trace stays readable (`trace`).
pub fn attempts(root: &Path, journey_id: Uuid) -> Result<Vec<Uuid>, DurableError> {
    let mut out: Vec<Uuid> = fs::read_dir(root.join(journey_id.to_string()))?
        .filter_map(|e| {
            let name = e.ok()?.file_name();
            Uuid::parse_str(name.to_str()?.strip_suffix(".jsonl")?).ok()
        })
        .collect();
    out.sort();
    Ok(out)
}

/// An attempt's records, read-only and without the lock, so a past attempt (or the one a live
/// process is writing) can be inspected at any time.
pub fn trace(root: &Path, journey_id: Uuid, attempt: Uuid) -> Result<Vec<Record>, DurableError> {
    let path = root
        .join(journey_id.to_string())
        .join(format!("{attempt}.jsonl"));
    let mut file = open_private(&path, OpenOptions::new().read(true))?;
    Ok(records(&path, &mut file)?.0)
}

/// Replays one attempt's records on a fresh route scheduler of the pinned plan and checks that it
/// decides what was recorded. Returns the hash chain after the last record.
fn replay(
    path: &Path,
    recs: &[Record],
    journey_id: Uuid,
    attempt_id: Uuid,
    sched: &mut RouteScheduler,
    after: &mut dyn FnMut(&RouteScheduler, &Record),
) -> Result<String, DurableError> {
    let mut chain_now = String::new();
    for (i, r) in recs.iter().enumerate() {
        let why = |w: &str| journal_error(path, format!("record {}: {w}", i + 1));
        if r.seq != i as u64 + 1 {
            return Err(why("sequence numbers are not contiguous"));
        }
        match (&r.input, i) {
            (
                Input::Begin {
                    journey_id: rid,
                    attempt_id: aid,
                    plan_hash,
                    ..
                },
                0,
            ) if *rid == journey_id && *aid == attempt_id && plan_hash == sched.plan_hash() => {}
            (Input::Begin { .. }, _) => return Err(why("not the Begin of this attempt")),
            (_, 0) => return Err(why("an attempt starts with its Begin")),
            _ => {}
        }
        let before = sched.events().len();
        stop(sched, &r.input).map_err(|e| why(&format!("replay refused it: {e}")))?;
        chain_now = chain(&chain_now, r, sched, before)?;
        if sched.events().len() as u64 != r.events || chain_now != r.chain {
            return Err(why(
                "replaying it does not give the decisions recorded (edited, or another build)",
            ));
        }
        after(sched, r);
    }
    Ok(chain_now)
}

/// A journey as its journal has it, for a viewer (#312).
pub struct Peek {
    pub route_scheduler: RouteScheduler,
    /// The latest attempt's records.
    pub records: Vec<Record>,
    /// A process holds the journey.
    pub live: bool,
    pub since: std::collections::BTreeMap<String, u64>,
    pub attempt_id: Uuid,
}

/// Reads run `journey_id` without changing it: nothing is written, truncated or marked interrupted,
/// and a journey a process is working on can be read at any time.
pub fn peek(root: &Path, journey_id: Uuid) -> Result<Peek, DurableError> {
    use fs4::fs_std::FileExt;
    let dir = root.join(journey_id.to_string());
    let plan_path = dir.join("plan.json");
    let mut text = String::new();
    open_private(&plan_path, OpenOptions::new().read(true))?.read_to_string(&mut text)?;
    let plan: Value =
        serde_json::from_str(&text).map_err(|e| journal_error(&plan_path, e.to_string()))?;
    if let Some(said) = plan_refusal(&plan, &plan_path) {
        return Err(DurableError::Refused(said));
    }
    let mut route_scheduler = RouteScheduler::new(&plan).map_err(DurableError::Plan)?;
    // A shared lock is refused while a writer has the exclusive one, and goes with the handle.
    let lock = open_private(&dir.join("lock"), OpenOptions::new().read(true))?;
    let live = !matches!(FileExt::try_lock_shared(&lock), Ok(()));
    drop(lock);
    for attempt_id in attempts(root, journey_id)?.into_iter().rev() {
        let records = trace(root, journey_id, attempt_id)?;
        if records.is_empty() {
            continue;
        }
        let path = dir.join(format!("{attempt_id}.jsonl"));
        let mut since = std::collections::BTreeMap::new();
        let mut last: std::collections::BTreeMap<String, Status> =
            std::collections::BTreeMap::new();
        replay(
            &path,
            &records,
            journey_id,
            attempt_id,
            &mut route_scheduler,
            &mut |sched, r| {
                for (key, status) in sched.stops() {
                    if last.get(key) != Some(status) {
                        last.insert(key.to_owned(), status.clone());
                        since.insert(key.to_owned(), r.at_unix_ms);
                    }
                }
            },
        )?;
        return Ok(Peek {
            route_scheduler,
            records,
            live,
            since,
            attempt_id,
        });
    }
    Err(journal_error(&dir, "no attempt has begun"))
}

pub fn resume_command(root: &Path, journey_id: Uuid) -> String {
    let dir = root.join(journey_id.to_string());
    let mut command = format!("busfactory route resume {journey_id}");
    let headless = dir.join("headless").exists();
    if headless {
        command.push_str(" --headless");
    }
    if let Ok(found) = peek(root, journey_id) {
        let plan = fs::read(dir.join("plan.json")).unwrap_or_default();
        let plan: Value = serde_json::from_slice(&plan).unwrap_or_default();
        let all = attempts(root, journey_id).unwrap_or_default();
        let clis = all
            .last()
            .is_some_and(|a| live::journal_path(&dir, *a).exists());
        let mut next = found.route_scheduler;
        next.interrupt();
        next.resume();
        let mut named = BTreeSet::new();
        for stop in plan["stops"].as_array().into_iter().flatten() {
            let key = stop["key"].as_str().unwrap_or_default();
            if clis
                && !headless
                && stop["live"] == true
                && next.status(key) == Some(&Status::RequiresReconciliation)
                && next.reconcile(key, false, "nobody yet").is_ok()
            {
                named.insert(key.to_owned());
            }
        }
        next.advance();
        for (key, status) in next.stops() {
            if named.contains(key) || *status == Status::WaitingApproval {
                command.push_str(&format!(" --approve {key}"));
            }
        }
    }
    let here = std::env::current_dir().and_then(|here| here.canonicalize());
    if let Ok(project) = fs::read_to_string(dir.join("project.txt")) {
        if here.is_ok_and(|here| here != Path::new(&project)) {
            command.push_str(&format!(" --cwd {}", for_a_shell(&project)));
        }
    }
    command
}

impl Peek {
    /// The `route scheduler` object of `execution_status`: each stop's driver, parent and state (`queued`,
    /// `held`, `running`, `done`, `failed` and the rest), what a held one waits for, and which are
    /// running at once. A stop the journal says is running while no process holds the journey is
    /// `interrupted`.
    pub fn view(&self, journey_id: Uuid, plan: &Value) -> Value {
        let sched = &self.route_scheduler;
        let stops: Vec<Value> = sched
            .stops()
            .map(|(key, status)| {
                let planned = plan["stops"]
                    .as_array()
                    .and_then(|all| all.iter().find(|p| p["key"] == key));
                let label = match status {
                    Status::Pending | Status::Ready => "queued",
                    Status::WaitingApproval => "held",
                    Status::Running if self.live => "running",
                    Status::Running | Status::Interrupted => "interrupted",
                    Status::Completed => "done",
                    Status::Failed { .. } | Status::Escalated => "failed",
                    Status::Skipped => "skipped",
                    Status::Cancelled => "cancelled",
                    Status::RequiresReconciliation => "needs_reconciliation",
                };
                let mut row = serde_json::json!({
                    "stop": key,
                    "driver": planned.map_or(Value::Null, |p| p["driver"].clone()),
                    "parent": planned.map_or(Value::Null, |p| p["parent"].clone()),
                    "status": label,
                    "attempts": sched.attempts(key),
                    "since_ms": self.since.get(key),
                });
                if *status == Status::WaitingApproval {
                    row["held_for"] = serde_json::json!(sched.pending(key));
                }
                row
            })
            .collect();
        let running: Vec<&Value> = stops
            .iter()
            .filter(|s| s["status"] == "running")
            .map(|s| &s["stop"])
            .collect();
        serde_json::json!({
            "journey_id": journey_id.to_string(),
            "state": sched.state(),
            "live": self.live,
            "running": running,
            "stops": stops,
        })
    }
}

/// The plan and the `route scheduler` view of journey `journey_id` in `root`, read without changing anything.
pub fn watch(root: &Path, journey_id: &str) -> Option<(Value, Value)> {
    let id = Uuid::parse_str(journey_id).ok()?;
    let seen = peek(root, id).ok()?;
    let text = fs::read(root.join(id.to_string()).join("plan.json")).ok()?;
    let plan: Value = serde_json::from_slice(&text).ok()?;
    let view = seen.view(id, &plan);
    Some((plan, view))
}

/// The newest journey of route `name`, started in `project`, that a process is working on. `root`
/// holds the journeys of every project, and a journey that names none is nobody's. Run ids sort by the
/// time they were made, and only the newest few are looked at.
pub fn live_journey(root: &Path, project: &Path, name: &str) -> Option<String> {
    let project = project.canonicalize().ok()?;
    let project = project.to_string_lossy();
    let mut ids: Vec<Uuid> = fs::read_dir(root)
        .ok()?
        .filter_map(|e| Uuid::parse_str(e.ok()?.file_name().to_str()?).ok())
        .collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    // Whose it is and the plan are read first: a journal is only replayed for a journey that matches.
    let named = |id: &str| {
        let ours = fs::read(root.join(id).join("project.txt"))
            .is_ok_and(|kept| kept == project.as_bytes());
        ours && fs::read(root.join(id).join("plan.json"))
            .ok()
            .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
            .is_some_and(|plan| plan["route"]["name"] == name)
    };
    ids.into_iter()
        .take(32)
        .map(|id| id.to_string())
        .find(|id| named(id) && watch(root, id).is_some_and(|(_, view)| view["live"] == true))
}

/// A journey open for writing. It holds the journey's lock for as long as it lives, so a second process
/// (or a second `open` in this one) gets `Live` and a restart can tell an orphan from a live journey.
pub struct Run {
    dir: PathBuf,
    journey_id: Uuid,
    attempt_id: Uuid,
    plan: Value,
    sched: RouteScheduler,
    path: PathBuf,
    journal: File,
    seq: u64,
    chain: String,
    /// Bytes of complete records, where a failed write is cut back to.
    len: u64,
    /// A failed write that could not be cut back: nothing more is written through this handle.
    broken: bool,
    _lock: File,
}

impl Run {
    fn lock(dir: &Path, journey_id: Uuid) -> Result<File, DurableError> {
        use fs4::fs_std::FileExt;
        let lock = open_private(
            &dir.join("lock"),
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )?;
        match lock.try_lock_exclusive() {
            Ok(()) => Ok(lock),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(DurableError::Live(journey_id)),
            Err(e) => Err(e.into()),
        }
    }

    /// Validates `plan`, pins it under a new journey id in `root` and begins the first attempt.
    pub fn create(root: &Path, plan: &Value) -> Result<Run, DurableError> {
        let sched = RouteScheduler::new(plan).map_err(DurableError::Plan)?;
        create_private_dir(root)?;
        let journey_id = Uuid::now_v7();
        let dir = root.join(journey_id.to_string());
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir)?;
        let mut f = open_private(
            &dir.join("plan.json"),
            OpenOptions::new().write(true).create_new(true),
        )?;
        f.write_all(&serde_json::to_vec(plan).map_err(io::Error::other)?)?;
        f.sync_all()?;
        let lock = Self::lock(&dir, journey_id)?;
        Self::begin(
            dir,
            journey_id,
            None,
            plan.clone(),
            sched,
            lock,
            BTreeSet::new(),
        )
    }

    fn begin(
        dir: PathBuf,
        journey_id: Uuid,
        previous: Option<Uuid>,
        plan: Value,
        sched: RouteScheduler,
        lock: File,
        spent_driver_handoffs: BTreeSet<String>,
    ) -> Result<Run, DurableError> {
        // Attempt ids sort in the order they were made, which is how `open` finds the latest.
        let attempt_id = loop {
            let id = Uuid::now_v7();
            if previous.is_none_or(|p| id > p) {
                break id;
            }
        };
        let path = dir.join(format!("{attempt_id}.jsonl"));
        let journal = open_private(
            &path,
            OpenOptions::new().read(true).append(true).create_new(true),
        )?;
        #[cfg(unix)]
        File::open(&dir)?.sync_all()?;
        let input = Input::Begin {
            journey_id,
            attempt_id,
            previous,
            plan_hash: sched.plan_hash().to_owned(),
            spent_driver_handoffs,
        };
        let mut next = sched.clone();
        stop(&mut next, &input).map_err(DurableError::Refused)?;
        let mut journey = Run {
            dir,
            journey_id,
            attempt_id,
            plan,
            sched,
            path,
            journal,
            seq: 0,
            chain: String::new(),
            len: 0,
            broken: false,
            _lock: lock,
        };
        journey.write(input, next, 0)?;
        Ok(journey)
    }

    /// Reopens run `journey_id` after a restart: takes its lock (`Live` if a process still has it),
    /// replays the latest attempt's journal on the pinned plan and checks it decides the same.
    /// A journey that had stops running is marked interrupted, since no process runs them any more;
    /// `Input::Resume` then picks it up. Opening twice records the interrupt once.
    pub fn open(root: &Path, journey_id: Uuid) -> Result<Run, DurableError> {
        let dir = root.join(journey_id.to_string());
        let lock = Self::lock(&dir, journey_id)?;
        let plan_path = dir.join("plan.json");
        let mut text = String::new();
        open_private(&plan_path, OpenOptions::new().read(true))?.read_to_string(&mut text)?;
        let plan: Value =
            serde_json::from_str(&text).map_err(|e| journal_error(&plan_path, e.to_string()))?;
        if let Some(said) = plan_refusal(&plan, &plan_path) {
            return Err(DurableError::Refused(said));
        }
        let mut sched = RouteScheduler::new(&plan).map_err(DurableError::Plan)?;
        // The latest attempt that got as far as its first record: a crash in `retry` before the
        // new attempt's `Begin` was synced leaves an empty file, which is not an attempt.
        let mut found = None;
        for attempt_id in attempts(root, journey_id)?.into_iter().rev() {
            let path = dir.join(format!("{attempt_id}.jsonl"));
            let mut journal = open_private(&path, OpenOptions::new().read(true).append(true))?;
            let (recs, len) = records(&path, &mut journal)?;
            if !recs.is_empty() {
                found = Some((attempt_id, path, journal, recs, len));
                break;
            }
        }
        let Some((attempt_id, path, journal, recs, len)) = found else {
            return Err(journal_error(&dir, "no attempt has begun"));
        };
        if journal.metadata()?.len() > len {
            journal.set_len(len)?;
            journal.sync_all()?;
        }
        let chain_now = replay(
            &path,
            &recs,
            journey_id,
            attempt_id,
            &mut sched,
            &mut |_, _| {},
        )?;
        let mut journey = Run {
            dir,
            journey_id,
            attempt_id,
            plan,
            sched,
            path,
            journal,
            seq: recs.len() as u64,
            chain: chain_now,
            len,
            broken: false,
            _lock: lock,
        };
        if journey.sched.stops().any(|(_, s)| *s == Status::Running) {
            journey.commit(Input::Interrupt)?;
        }
        Ok(journey)
    }

    pub fn journey_id(&self) -> Uuid {
        self.journey_id
    }

    pub fn attempt_id(&self) -> Uuid {
        self.attempt_id
    }

    pub fn route_scheduler(&self) -> &RouteScheduler {
        &self.sched
    }

    /// Applies `input` and returns what the host should do. The record is on disk before this
    /// returns; a refusal, or an input that changes nothing, writes nothing.
    pub fn apply(&mut self, input: Input) -> Result<Vec<Action>, DurableError> {
        if matches!(input, Input::Begin { .. }) {
            return Err(DurableError::Refused(
                "an attempt begins once, through create or retry".into(),
            ));
        }
        self.commit(input)
    }

    fn commit(&mut self, input: Input) -> Result<Vec<Action>, DurableError> {
        let mut next = self.sched.clone();
        let before = next.events().len();
        let actions = stop(&mut next, &input).map_err(DurableError::Refused)?;
        if next != self.sched {
            self.write(input, next, before)?;
        }
        Ok(actions)
    }

    fn write(
        &mut self,
        input: Input,
        next: RouteScheduler,
        before: usize,
    ) -> Result<(), DurableError> {
        if self.broken {
            return Err(journal_error(
                &self.path,
                "an earlier write failed and could not be undone; open the journey again",
            ));
        }
        let mut r = Record {
            version: JOURNAL_VERSION,
            id: Uuid::now_v7(),
            seq: self.seq + 1,
            at_unix_ms: match PINNED_CLOCK.load(std::sync::atomic::Ordering::Relaxed) {
                0 => SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64),
                pinned => pinned,
            },
            input,
            events: next.events().len() as u64,
            chain: String::new(),
        };
        r.chain = chain(&self.chain, &r, &next, before)?;
        let mut line = serde_json::to_vec(&r).map_err(io::Error::other)?;
        line.push(b'\n');
        if let Err(e) = self
            .journal
            .write_all(&line)
            .and_then(|()| self.journal.sync_data())
        {
            // Half a record must not sit under the next one.
            if self
                .journal
                .set_len(self.len)
                .and_then(|()| self.journal.sync_data())
                .is_err()
            {
                self.broken = true;
            }
            return Err(e.into());
        }
        self.len += line.len() as u64;
        self.seq = r.seq;
        self.chain = r.chain;
        self.sched = next;
        Ok(())
    }

    /// Hands a driver handoff's bytes over through `driver_handoff::deliver`, and writes the consent spent
    /// before returning them, so a restart (or a retry of the journey) never delivers it twice.
    pub fn deliver(
        &mut self,
        a: &TransferRecord,
        now: &Context,
        contents: Vec<(String, Vec<u8>)>,
    ) -> Result<Vec<(String, Vec<u8>)>, DurableError> {
        let mut spent = self.sched.spent_driver_handoffs.clone();
        let out = driver_handoff::deliver(a, now, contents, &mut spent)?;
        self.commit(Input::DriverHandoffSpent {
            preview_sha256: a.preview_sha256.clone(),
        })?;
        Ok(out)
    }

    /// Starts a new attempt of a failed or cancelled journey on the same pinned plan, under a new
    /// attempt id. The old journal is left as it was and made read-only. Refused while a stop
    /// still waits for a person to say whether it happened.
    pub fn retry(&mut self) -> Result<(), DurableError> {
        let state = self.sched.state();
        if !matches!(state, JourneyState::Failed | JourneyState::Cancelled) {
            return Err(DurableError::NotRetryable(state));
        }
        let open: Vec<String> = self
            .sched
            .stops()
            .filter(|(_, s)| **s == Status::RequiresReconciliation)
            .map(|(k, _)| k.to_owned())
            .collect();
        if !open.is_empty() {
            return Err(DurableError::NeedsReconciliation(open));
        }
        let sched = RouteScheduler::new(&self.plan).map_err(DurableError::Plan)?;
        // A duplicate of the locked handle shares the lock: if `begin` fails it is dropped and
        // this attempt still holds the journey, and once `next` replaces this one it holds it alone.
        let lock = self._lock.try_clone()?;
        let next = Self::begin(
            self.dir.clone(),
            self.journey_id,
            Some(self.attempt_id),
            self.plan.clone(),
            sched,
            lock,
            self.sched.spent_driver_handoffs.clone(),
        )?;
        let old = std::mem::replace(self, next);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&old.path, fs::Permissions::from_mode(0o400))?;
        }
        Ok(())
    }
}
