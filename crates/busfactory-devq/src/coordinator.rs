//! The one active coordinator of a pool (#412). It journals what it is about to do before it does
//! it, and then only moves a job on what the [`Backend`] shows: nothing is ever run locally, and
//! nothing whose outcome is unknown is run again unless somebody asks.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use busfactory_devq_core::api::{
    CancelResponse, HealthResponse, JobEvent, ListPage, ListQuery, LogPage, PoolStatus,
    QueueResponse, RetryResponse, RouterReport, StageResponse, SubmitResponse, WaitManyResponse, WaitResponse,
    WorkersResponse, API_VERSION, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT, MAX_LOG_PAGE_BYTES,
    MAX_WAIT_JOBS, MAX_WAIT_MS,
};
use busfactory_devq_core::backend::{
    service_name, Backend, BackendError, BackendErrorKind, PendingReason, Pull, ServiceObservation,
    ServiceSpec, TaskState, LABEL_ATTEMPT, LABEL_JOB, MAX_ATTEMPTS,
};
use busfactory_devq_core::cache::CacheMount;
use busfactory_devq_core::clock::Clock;
use busfactory_devq_core::config::{parse_duration_seconds, DevqConfig, DiskUse, Pool, Reloaded, Router, RETRY_BRAKE_REASON};
use busfactory_devq_core::error::RETRY_AFTER_SECONDS;
use busfactory_devq_core::report::{
    verify_report_line, FinalReport, LogChunk, LogStream, Termination, REPORT_LINE_PREFIX,
};
use busfactory_devq_core::resources::{format_bytes, format_cpu, format_memory, parse_bytes};
use busfactory_devq_core::snapshot::{unpack, SnapshotLimits, SnapshotManifest};
use busfactory_devq_core::api::PoolLimits;
use busfactory_devq_core::worker::{DeclaredNode, DiskInfo, Hardware, NodeLoad};
use busfactory_devq_core::{
    AttemptId, Availability, Blocker, DevqError, ErrorCode, FinishTerms, GpuProbe, Gpus, JobId, JobOutcome, JobRequest,
    JobState, JobStatus, NodeFit, NodeScore, OomEvidence, OutcomeKind, Placement, Platform, ResourceRequest,
    WorkerInfo,
};
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::{watch, Notify};

use sha2::Digest;
use crate::audit;
use crate::auth::Principal;
use crate::backup;
use crate::journal_health;
use crate::removal;
use crate::roster;
use crate::store::{self, int, internal, Record};
use crate::tuning;
use budget::{elapsed_ms, Phase};

mod arch_share;
mod budget;
mod cache;
mod cleaning;
mod finish;
mod gc;
mod headroom;
mod pool;
mod pool_watch;
mod reap;
mod runner;

/// How often the loop looks at the backend when nothing wakes it.
const TICK: Duration = Duration::from_secs(1);
const GPU_REPORT_TTL_MS: u64 = 180_000;
const MEMBERSHIP_EVERY_MS: u64 = 30_000;
const STALLED_PASSES: usize = 3;

type OverBudget = Option<(u64, busfactory_devq_core::slow_pass::SlowPass)>;
const AUTO_RETRY_BASE_MS: i64 = 30_000;
const AUTO_RETRY_WINDOW_MS: i64 = 3_600_000;



pub struct Coordinator {
    config: RwLock<Arc<DevqConfig>>,
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    db: Mutex<Connection>,
    writes: Mutex<journal_health::WriteTimes>,
    journal_micros: AtomicU64,
    commits: Arc<AtomicU64>,
    observed: Mutex<Observed>,
    held_touches: Mutex<Option<Vec<JobId>>>,
    last_heartbeat_ms: Mutex<Option<u64>>,
    recent_passes_ms: Mutex<VecDeque<u64>>,
    pass_seq: AtomicU64,
    phase_ran: Mutex<HashMap<Phase, u64>>,
    over_budget: Mutex<OverBudget>,
    changed: Mutex<HashMap<JobId, watch::Sender<u64>>>,
    activity: AtomicU64,
    live: Mutex<HashMap<JobId, u64>>,
    /// Wakes the loop early after a submission, cancel or retry.
    wake: Notify,
    backing_up: Arc<std::sync::atomic::AtomicBool>,
    /// One reconciliation at a time.
    tick: tokio::sync::Mutex<()>,
    /// `None` while the backend answers, else what it said.
    backend_error: Mutex<Option<String>>,
    seen_workers: Mutex<Vec<WorkerInfo>>,
    gpu_reports: Mutex<HashMap<String, (GpuProbe, u64)>>,
    warned: Mutex<HashMap<String, String>>,
    cooling: Mutex<HashMap<String, u64>>,
    disk_placed: Mutex<HashMap<String, u64>>,
    holding: Mutex<HashMap<String, Hold>>,
    loads: Mutex<HashMap<String, (NodeLoad, u64)>>,
    hold_log: crate::holdback::HoldLog,
    finish: finish::Shared,
    mem_available: Mutex<HashMap<String, (u64, u64)>>,
    backoff: Mutex<busfactory_devq_core::headroom::Backoff>,
    hardware: Mutex<HashMap<String, Hardware>>,
    readers: store::Readers,
    /// What job tokens are made from; see [`runner`].
    runner_key: Vec<u8>,
    /// The CA handed to workers, when `server.worker_ca` names one.
    worker_ca: Option<String>,
    janitor: Mutex<Option<Arc<crate::cleanup::Janitor>>>,
    config_path: Mutex<Option<PathBuf>>,
    last_cleanup_ms: Mutex<Option<u64>>,
    live_services: Mutex<std::collections::HashSet<String>>,
    uncleaned: Mutex<HashMap<String, (AttemptId, String)>>,
    last_sweeps: Mutex<std::collections::BTreeMap<String, busfactory_devq_core::api::LastSweep>>,
    reaping: Mutex<reap::Reaping>,
    last_trim_ms: Mutex<Option<u64>>,
    pulls: Mutex<HashMap<(String, String), bool>>,
    unremoved: Mutex<HashMap<String, u64>>,
    cache_swept_ms: AtomicU64,
    cache_forge_ms: AtomicU64,
    upkeep: tokio::sync::Mutex<()>,
    last_pass_ms: Mutex<Option<u64>>,
    last_membership_ms: Mutex<Option<u64>>,
    node_watch: Mutex<busfactory_devq_core::pool_watch::NodeWatch>,
    last_restore_ms: Mutex<HashMap<String, u64>>,
    drift_since: Mutex<HashMap<String, u64>>,
    host_named: std::sync::atomic::AtomicBool,
    /// Held for the life of the coordinator; the locks go when the files close.
    _locks: Vec<File>,
}

struct TouchHold<'a>(&'a Coordinator);

impl<'a> TouchHold<'a> {
    fn hold(coordinator: &'a Coordinator) -> Self {
        *lock(&coordinator.held_touches) = Some(Vec::new());
        Self(coordinator)
    }
}

impl Drop for TouchHold<'_> {
    fn drop(&mut self) {
        let held = lock(&self.0.held_touches).take().unwrap_or_default();
        for job in held {
            self.0.touch(job);
        }
    }
}

#[derive(Default)]
struct Observed {
    confirmed: Vec<AttemptId>,
    gone: Vec<AttemptId>,
    moves: Vec<Move>,
    stopped: Vec<(Stop, JobOutcome)>,
    doubtful: Vec<(AttemptId, Vec<String>)>,
    reasons: Vec<(AttemptId, String)>,
    unconfirmed: Vec<(JobStatus, String)>,
}

struct Stop {
    job: JobStatus,
    name: String,
    intent: String,
    state: JobState,
    reason: String,
    outcome: JobOutcome,
    cool: Option<(String, u64)>,
}

struct KeptOutput {
    chunks: Vec<LogChunk>,
    truncated: bool,
    engine: String,
    seen_last: u64,
    stored: String,
}

struct Move {
    attempt: AttemptId,
    next: JobState,
    reason: Option<String>,
    worker: Option<String>,
}

struct Hold {
    next_ms: u64,
    step_ms: u64,
    error: BackendError,
}

const LOAD_TTL_MS: u64 = 60_000;
const SAMPLE_WINDOW: usize = 20;
const HINT_AFTER: usize = 3;
const DERIVE_AFTER: usize = 10;
const RESERVE_MARGIN: f64 = 1.25;

fn p95(peaks: &[u64]) -> u64 {
    let mut sorted = peaks.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() * 95).div_ceil(100).max(1) - 1]
}

fn hint_from(peaks: &[u64], starved: &[u32], request: &JobRequest) -> Option<String> {
    if let Some(worst) = starved.iter().max() {
        return Some(format!(
            "{} of the last {} runs of jobs like this were starved of memory (up to {worst}% stalled), the request reserves {}, ask for more",
            starved.len(),
            starved.len() + peaks.len(),
            format_bytes(request.reservation().memory_bytes)
        ));
    }
    (peaks.len() >= HINT_AFTER).then(|| {
        format!(
            "jobs like this peaked at {} over the last {} runs, the request reserves {}",
            format_bytes(p95(peaks)),
            peaks.len(),
            format_bytes(request.reservation().memory_bytes)
        )
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn exclusive(path: &Path) -> Result<File, DevqError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| {
            DevqError::new(
                ErrorCode::InvalidConfig,
                format!("cannot open {}: {e}", path.display()),
            )
        })?;
    file.try_lock().map_err(|e| {
        DevqError::new(
            ErrorCode::InvalidState,
            format!(
                "another coordinator is running ({} is held: {e})",
                path.display()
            ),
        )
    })?;
    Ok(file)
}

/// The record of `job`, if `who` may see it.
fn owned(db: &Connection, who: &Principal, job: JobId) -> Result<Record, DevqError> {
    let record = store::job(db, job)?
        .ok_or_else(|| DevqError::new(ErrorCode::NotFound, format!("no job {job}")))?;
    if !who.operator && record.job.principal != who.name {
        return Err(DevqError::new(
            ErrorCode::PermissionDenied,
            format!("job {job} belongs to somebody else"),
        ));
    }
    Ok(record)
}

#[derive(Clone)]
pub struct Told {
    pub state: Option<(JobState, u32)>,
    pub cursor: u64,
    pub ended: bool,
}

fn check_job_count(jobs: &[JobId]) -> Result<(), DevqError> {
    if jobs.is_empty() || jobs.len() > MAX_WAIT_JOBS {
        return Err(DevqError::new(
            ErrorCode::InvalidArgument,
            format!("wait for between 1 and {MAX_WAIT_JOBS} jobs at a time"),
        ));
    }
    Ok(())
}

fn snapshot_known(db: &Connection, digest: &str) -> Result<bool, DevqError> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM snapshots WHERE digest = ?1)",
        [digest],
        |r| r.get(0),
    )
    .map_err(internal)
}

/// What changes with a state. `None` fields keep what is there.
#[derive(Default)]
struct Change<'a> {
    reason: Option<&'a str>,
    worker: Option<&'a str>,
    outcome: Option<JobOutcome>,
}

fn ended(kind: OutcomeKind, code: Option<ErrorCode>, message: &str) -> JobOutcome {
    JobOutcome {
        outcome: kind,
        command_exit_code: None,
        error_code: code,
        message: Some(message.to_string()),
        oom: OomEvidence::None,
    }
}

impl Coordinator {
    /// Takes ownership of the state directory (and, with `pool_locks`, of the pool name on this
    /// machine) and opens the journal. A second coordinator is refused.
    pub fn open(
        config: DevqConfig,
        pool_locks: Option<&Path>,
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, DevqError> {
        config.validate()?;
        let dir = &config.server.state_dir;
        let make = |dir: &Path| {
            std::fs::create_dir_all(dir).map_err(|e| {
                DevqError::new(
                    ErrorCode::InvalidConfig,
                    format!("cannot create {}: {e}", dir.display()),
                )
            })
        };
        make(dir)?;
        let blobs = config.server.blob_dir();
        make(&blobs.join("snapshots"))?;
        make(&blobs.join("staging"))?;
        make(&blobs.join("artifacts"))?;
        make(&blobs.join("logs"))?;
        let mut locks = vec![exclusive(&dir.join("coordinator.lock"))?];
        if let Some(pool_locks) = pool_locks {
            make(pool_locks)?;
            locks.push(exclusive(
                &pool_locks.join(format!("{}.lock", config.pool.name)),
            )?);
        }
        let mut db = store::open(&dir.join("journal.sqlite"), &config.pool.name)?;
        store::clamp_logs(&db, blobs)?;
        let readers = store::Readers::new(&dir.join("journal.sqlite"))?;
        // Whatever an upload left behind when the last coordinator died; the lock is ours now.
        for left in std::fs::read_dir(blobs.join("staging"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let _ = std::fs::remove_file(left.path());
        }
        let config_hash = sha2::Sha256::digest(serde_json::to_string(&config).unwrap_or_default())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if let Err(e) = audit::record_start(&db, clock.now_ms(), env!("CARGO_PKG_VERSION"), &config_hash, &config.pool.name) {
            tracing::warn!(error = %e, "could not record the start in the audit");
        }
        if let Err(e) = roster::seed(&db, clock.now_ms(), &config.pool.expected_workers, &crate::nodes::removed(dir)) {
            tracing::warn!(error = %e, "could not seed the node roster");
        }
        let roster_roles: Vec<_> = roster::all(&db).unwrap_or_default().into_iter().filter_map(|m| Some((m.hostname, m.role?))).collect();
        match tuning::record_outage_on_start(&db, clock.now_ms()) {
            Ok(Some(seconds)) => {
                tracing::warn!(
                    seconds,
                    "the coordinator was down: the gap is recorded for tune"
                )
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "could not record the last outage"),
        }
        let runner_key = runner::key(dir)?;
        let worker_ca = config
            .server
            .worker_ca
            .as_ref()
            .map(|path| {
                std::fs::read_to_string(path).map_err(|e| {
                    DevqError::new(
                        ErrorCode::InvalidConfig,
                        format!("server.worker_ca {}: {e}", path.display()),
                    )
                })
            })
            .transpose()?;
        let cooling = store::cooling(&db, clock.now_ms())?;
        let backoff = Self::restored_backoff(&db, clock.now_ms())?;
        for (job, number, nodes) in store::doubtful_removals(&db)? {
            backend.remember_doubtful(&service_name(&config.pool.name, job, number), nodes);
        }
        let opened_ms = clock.now_ms();
        let commits = Arc::new(AtomicU64::new(0));
        let counted = commits.clone();
        db.commit_hook(Some(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            false
        }))
        .map_err(internal)?;
        Ok(Arc::new(Self {
            runner_key,
            worker_ca,
            config: RwLock::new(Arc::new(roster_roles.into_iter().fold(config, |mut c, (name, role)| {
                c.set_node_role(&name, role);
                c
            }))),
            backend,
            clock,
            db: Mutex::new(db),
            writes: Mutex::default(),
            journal_micros: AtomicU64::new(0),
            commits,
            observed: Mutex::default(),
            held_touches: Mutex::default(),
            last_heartbeat_ms: Mutex::new(None),
            recent_passes_ms: Mutex::default(),
            pass_seq: AtomicU64::new(0),
            phase_ran: Mutex::default(),
            over_budget: Mutex::default(),
            changed: Mutex::default(),
            activity: AtomicU64::new(0),
            live: Mutex::default(),
            wake: Notify::new(),
            backing_up: Arc::default(),
            tick: tokio::sync::Mutex::new(()),
            backend_error: Mutex::new(Some("the backend has not been asked yet".into())),
            seen_workers: Mutex::default(),
            gpu_reports: Mutex::default(),
            warned: Mutex::default(),
            cooling: Mutex::new(cooling),
            disk_placed: Mutex::default(),
            holding: Mutex::default(),
            pulls: Mutex::default(),
            loads: Mutex::default(),
            hold_log: Default::default(),
            finish: finish::Shared::new(),
            mem_available: Mutex::default(),
            backoff: Mutex::new(backoff),
            hardware: Mutex::default(),
            readers,
            janitor: Mutex::default(),
            config_path: Mutex::default(),
            last_cleanup_ms: Mutex::default(),
            live_services: Mutex::default(),
            uncleaned: Mutex::default(),
            last_sweeps: Mutex::default(),
            reaping: Mutex::default(),
            last_trim_ms: Mutex::default(),
            unremoved: Mutex::new(HashMap::new()),
            cache_swept_ms: AtomicU64::new(opened_ms),
            cache_forge_ms: AtomicU64::new(opened_ms),
            upkeep: tokio::sync::Mutex::new(()),
            last_pass_ms: Mutex::new(None),
            last_membership_ms: Mutex::new(None),
            node_watch: Mutex::default(),
            last_restore_ms: Mutex::default(),
            drift_since: Mutex::default(),
            host_named: std::sync::atomic::AtomicBool::new(false),
            _locks: locks,
        }))
    }

    pub fn record_stop(&self, signal: &str) {
        if let Err(e) = audit::record_stop(&lock(&self.db), self.clock.now_ms(), signal) {
            tracing::warn!(error = %e, "could not record the stop in the audit");
        }
    }

    pub fn audit_since(&self, from_ms: u64) -> Result<Vec<audit::Entry>, DevqError> {
        audit::since(&*self.readers.get()?, from_ms)
    }

    pub fn post_audit(&self, who: &Principal, posted: &audit::Posted) -> Result<(), DevqError> {
        if !who.operator {
            return Err(DevqError::new(ErrorCode::PermissionDenied, "only an operator token writes to the audit"));
        }
        let db = lock(&self.db);
        let now = self.clock.now_ms();
        if posted.kind == "restart_intent" {
            let reason = posted.detail["reason"].as_str().unwrap_or("no reason given");
            return audit::record_intent(&db, now, &who.name, reason);
        }
        if !posted.kind.starts_with("node_") && posted.kind != "doctor_fix" {
            return Err(DevqError::new(
                ErrorCode::InvalidArgument,
                format!("{:?} is not a kind a client may post: node_*, doctor_fix or restart_intent", posted.kind),
            ));
        }
        audit::record(&db, now, &who.name, &posted.kind, &posted.subject, posted.detail.clone())
    }

    pub fn roster(&self) -> Result<Vec<roster::Member>, DevqError> {
        roster::all(&*self.readers.get()?)
    }

    fn operator_naming_a_host(who: &Principal, name: &str) -> Result<(), DevqError> {
        if !who.operator {
            return Err(DevqError::new(ErrorCode::PermissionDenied, "only an operator token changes a node"));
        }
        let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !plain {
            return Err(DevqError::new(ErrorCode::InvalidArgument, format!("{name:?} must be a host name (letters, digits, `.`, `_`, `-`)")));
        }
        Ok(())
    }

    pub async fn set_role(&self, who: &Principal, name: &str, change: &roster::RoleChange) -> Result<(), DevqError> {
        Self::operator_naming_a_host(who, name)?;
        use busfactory_devq_core::config::Role;
        if change.role == Role::Worker && self.config().server.reserve.is_none() {
            let workers = self.backend.workers().await.map_err(|e| {
                DevqError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("the manager cannot be asked, so it is not known whether {name} runs the coordinator: {}", e.message),
                )
            })?;
            if workers.iter().any(|w| w.hosts_coordinator && w.hostname.eq_ignore_ascii_case(name)) {
                return Err(DevqError::new(
                    ErrorCode::InvalidArgument,
                    format!("{name} runs the coordinator, so it can only be a worker together with server.reserve: set server.reserve first"),
                ));
            }
        }
        {
            let db = lock(&self.db);
            roster::set_role(&db, self.clock.now_ms(), name, change, &who.name)?;
            let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
            let mut next = (**current).clone();
            next.set_node_role(name, change.role);
            *current = Arc::new(next);
        }
        if change.role == Role::Control {
            self.backend.drop_node_label(name).await.map_err(|e| DevqError::new(ErrorCode::ManagerUnavailable, e.message))?;
        }
        self.wake.notify_one();
        Ok(())
    }

    pub async fn set_node(&self, who: &Principal, name: &str, change: &roster::NodeChange) -> Result<(), DevqError> {
        Self::operator_naming_a_host(who, name)?;
        if change.standing == roster::Standing::In {
            let config = self.config();
            let by_role = config
                .node_roles()
                .any(|(node, role)| role == busfactory_devq_core::config::Role::Control && node.eq_ignore_ascii_case(name));
            let by_host = self
                .backend
                .workers()
                .await
                .is_ok_and(|workers| workers.iter().any(|w| w.hostname.eq_ignore_ascii_case(name) && config.is_control(w)));
            if by_role || by_host {
                return Err(DevqError::new(
                    ErrorCode::InvalidArgument,
                    format!("{name} is a control node, so it cannot be added to the roster: give it nodes.{name}.role = \"worker\" together with server.reserve first"),
                ));
            }
        }
        roster::set(&lock(&self.db), self.clock.now_ms(), name, change.standing, &change.why, &who.name)?;
        let applied = match change.standing {
            roster::Standing::In => self.backend.restore_node_label(name).await,
            roster::Standing::Out | roster::Standing::Maintenance => self.backend.drop_node_label(name).await,
        };
        applied.map_err(|e| DevqError::new(ErrorCode::ManagerUnavailable, e.message))
    }

    pub(crate) fn audit(&self, actor: &str, kind: &str, subject: &str, detail: serde_json::Value) {
        if let Err(e) = audit::record(&lock(&self.db), self.clock.now_ms(), actor, kind, subject, detail) {
            tracing::warn!(error = %e, kind, "could not record in the audit");
        }
    }

    pub fn config(&self) -> Arc<DevqConfig> {
        self.config.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_config_path(&self, path: Option<PathBuf>) {
        *lock(&self.config_path) = path;
    }

    fn config_file(&self) -> Result<DevqConfig, DevqError> {
        let path = lock(&self.config_path).clone().ok_or_else(|| {
            DevqError::new(
                ErrorCode::InvalidState,
                "the coordinator was started without a config file, so there is nothing to reload",
            )
        })?;
        let mut next = DevqConfig::load(Some(&path))?;
        for member in self.roster()? {
            if let Some(role) = member.role {
                next.set_node_role(&member.hostname, role);
            }
        }
        Ok(next)
    }

    pub fn pending_reload(&self) -> Result<Reloaded, DevqError> {
        let next = self.config_file()?;
        Ok(self.config().reloaded(next))
    }

    pub fn reload(&self, actor: &str) -> Result<Reloaded, DevqError> {
        let next = self.config_file()?;
        let reloaded = {
            let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
            let reloaded = current.reloaded(next);
            let janitor = crate::cleanup_docker::janitor(&reloaded.config)?;
            *lock(&self.janitor) = janitor.map(Arc::new);
            *current = Arc::new(reloaded.config.clone());
            reloaded
        };
        if !reloaded.changed.is_empty() || !reloaded.restart_needed.is_empty() {
            self.audit(
                actor,
                "config_reload",
                &reloaded.config.pool.name,
                serde_json::json!({ "changed": reloaded.changed, "restart_needed": reloaded.restart_needed }),
            );
        }
        self.wake.notify_one();
        Ok(reloaded)
    }

    pub async fn run(&self) {
        tokio::join!(self.dispatch_loop(), self.upkeep_loop(), self.reap_loop());
    }

    async fn upkeep_loop(&self) {
        loop {
            if let Err(e) = self.cache_upkeep().await {
                tracing::warn!(error = %e, "cache upkeep failed");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn dispatch_loop(&self) {
        const IDLE_TICK: Duration = Duration::from_secs(10);
        const BUSY_FOR: Duration = Duration::from_secs(10);
        let working: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == JobState::Queued)
            .collect();
        let mut seen = self.activity.load(Ordering::Relaxed);
        let mut busy_until = tokio::time::Instant::now();
        loop {
            if let Err(e) = self.reconcile().await {
                tracing::error!(error = %e, "reconciliation failed");
            }
            self.heartbeat();
            self.backup_if_due();
            let now = tokio::time::Instant::now();
            if self.activity.load(Ordering::Relaxed) != seen {
                seen = self.activity.load(Ordering::Relaxed);
                busy_until = now + BUSY_FOR;
            }
            let working_now = self
                .readers
                .get()
                .and_then(|db| store::in_states(&db, &working))
                .map_or(true, |found| !found.is_empty());
            let pause = if now < busy_until || working_now {
                TICK
            } else {
                IDLE_TICK
            };
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
    }

    fn backup_if_due(&self) {
        use std::sync::atomic::Ordering;
        let Some(settings) = self.config().server.backup.clone() else {
            return;
        };
        let now = self.clock.now_ms();
        let every_ms = parse_duration_seconds(&settings.every).unwrap_or(900) * 1000;
        let due = backup::status(&settings.to)
            .last_backup_ms
            .is_none_or(|at| now.saturating_sub(at) >= every_ms);
        if !due || self.backing_up.swap(true, Ordering::SeqCst) {
            return;
        }
        let state_dir = self.config().server.state_dir.clone();
        let blob_dir = self.config().server.blob_dir().to_path_buf();
        let pool = self.config().pool.name.clone();
        let running = self.backing_up.clone();
        tokio::task::spawn_blocking(move || {
            let docker = |args: &[String]| {
                let argv: Vec<String> = std::iter::once("docker".to_string())
                    .chain(args.iter().cloned())
                    .collect();
                backup::command(&argv)
            };
            match backup::cycle(&state_dir, &blob_dir, &settings, &pool, now, &docker) {
                Ok(done) => {
                    tracing::info!(backup = %done.backup, pruned = done.pruned.len(), drilled = ?done.drilled, "backup taken")
                }
                Err(e) => tracing::error!(error = %e, "backup failed"),
            }
            running.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn degraded(&self) -> Option<String> {
        const STALL_MS: u64 = 5_000;
        let recent = lock(&self.recent_passes_ms);
        (recent.len() == STALLED_PASSES && recent.iter().all(|ms| *ms > STALL_MS)).then(|| {
            format!(
                "held: control plane degraded ({STALLED_PASSES} passes in a row over {} s)",
                STALL_MS / 1_000
            )
        })
    }

    fn track_budget(&self, slow: Option<busfactory_devq_core::slow_pass::SlowPass>) {
        let mut over = lock(&self.over_budget);
        let Some(slow) = slow else {
            *over = None;
            return;
        };
        let since = over.as_ref().map_or(self.clock.now_ms(), |(since, _)| *since);
        *over = Some((since, slow));
    }

    fn slow_passes(&self) -> Option<(String, busfactory_devq_core::slow_pass::SlowPass)> {
        const SLOW_PASSES_MINUTES: u64 = 5;
        let (since, slow) = lock(&self.over_budget).clone()?;
        let minutes = self.clock.now_ms().saturating_sub(since) / 60_000;
        if minutes < SLOW_PASSES_MINUTES {
            return None;
        }
        let line = format!(
            "reconcile passes have been over limits.pass_budget_ms ({} ms) for {SLOW_PASSES_MINUTES} minutes; {}",
            self.config().limits.pass_budget_ms,
            slow.detail()
        );
        Some((line, slow))
    }

    pub(crate) fn note_pass(&self, duration_ms: u64) {
        let mut recent = lock(&self.recent_passes_ms);
        if recent.len() == STALLED_PASSES {
            recent.pop_front();
        }
        recent.push_back(duration_ms);
    }

    fn heartbeat(&self) {
        const HEARTBEAT_EVERY_MS: u64 = 60_000;
        let now = self.clock.now_ms();
        {
            let mut last = lock(&self.last_heartbeat_ms);
            if last.is_some_and(|at| now.saturating_sub(at) < HEARTBEAT_EVERY_MS) {
                return;
            }
            *last = Some(now);
        }
        match journal_health::record_heartbeat(&lock(&self.db), now) {
            Ok(ms) => {
                let mut writes = lock(&self.writes);
                writes.record(now, ms);
                if let Some(p99) = writes.p99(now).filter(|p| *p > journal_health::SLOW_WRITE_MS) {
                    tracing::warn!(
                        p99_ms = p99,
                        "journal writes are slow: run busfactory doctor --devq"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "journal heartbeat failed"),
        }
    }

    fn watch(&self, job: JobId) -> watch::Receiver<u64> {
        let mut channels = lock(&self.changed);
        channels.retain(|_, channel| channel.receiver_count() > 0);
        channels
            .entry(job)
            .or_insert_with(|| watch::Sender::new(0))
            .subscribe()
    }

    fn touch(&self, job: JobId) {
        if let Some(held) = lock(&self.held_touches).as_mut() {
            held.push(job);
            return;
        }
        self.activity.fetch_add(1, Ordering::Relaxed);
        if let Some(channel) = lock(&self.changed).get(&job) {
            channel.send_modify(|n| *n += 1);
        }
    }

    fn touch_all(&self) {
        self.activity.fetch_add(1, Ordering::Relaxed);
        for channel in lock(&self.changed).values() {
            channel.send_modify(|n| *n += 1);
        }
    }

    /// Journals a move of an attempt if the transition table allows it from where it is now, which
    /// may no longer be where the caller last saw it. Says whether it moved.
    fn advance(
        &self,
        db: &Connection,
        attempt: AttemptId,
        next: JobState,
        change: Change<'_>,
    ) -> Result<bool, DevqError> {
        let id = attempt.to_string();
        let (state, reason, worker): (String, Option<String>, Option<String>) = db
            .query_row(
                "SELECT state, reason, worker_id FROM attempts WHERE id = ?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(internal)?;
        let current: JobState = state.parse()?;
        let moves = current.can_become(next);
        // A new reason or worker for the same state is still worth journalling.
        let news = change.reason.is_some_and(|r| reason.as_deref() != Some(r))
            || change.worker.is_some_and(|w| worker.as_deref() != Some(w));
        if !(moves || (current == next && news && !current.is_terminal())) {
            return Ok(false);
        }
        let now = int(self.clock.now_ms());
        let started = matches!(next, JobState::Running | JobState::Collecting).then_some(now);
        let finished = next.is_terminal().then_some(now);
        let ran_out = change
            .outcome
            .as_ref()
            .is_some_and(|o| o.error_code == Some(ErrorCode::ExecutionTimeout));
        let oomed = change.outcome.as_ref().is_some_and(|o| {
            o.oom != OomEvidence::None || o.error_code == Some(ErrorCode::OutOfMemory)
        });
        let outcome = change
            .outcome
            .map(|o| serde_json::to_string(&o))
            .transpose()
            .map_err(internal)?;
        let write_started = std::time::Instant::now();
        let synced = db.is_autocommit();
        db.execute(
            "UPDATE attempts SET state = ?2, reason = ?3, worker_id = COALESCE(?4, worker_id),
                 updated_ms = ?5, started_ms = COALESCE(started_ms, ?6),
                 finished_ms = COALESCE(finished_ms, ?7), outcome = COALESCE(?8, outcome),
                 intent = CASE WHEN ?9 THEN NULL ELSE intent END
             WHERE id = ?1",
            params![
                id,
                next.as_str(),
                change.reason,
                change.worker,
                now,
                started,
                finished,
                outcome,
                moves && next.is_terminal()
            ],
        )
        .map_err(internal)?;
        self.note_write(write_started, synced);
        if moves {
            db.execute(
                "INSERT INTO events (id, attempt_id, at_ms, state, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![AttemptId::new().to_string(), id, now, next.as_str(), change.reason],
            )
            .map_err(internal)?;
        }
        if moves && (next.is_terminal() || next == JobState::OutcomeUnknown) {
            store::settle_cache_key(db, &id, next, oomed)?;
            if next.is_terminal() {
                self.back_off_after(db, &id, oomed)?;
            }
        }
        if moves && matches!(next, JobState::Succeeded | JobState::Failed) {
            self.finish.ended();
        }
        let job: String = db
            .query_row("SELECT job_id FROM attempts WHERE id = ?1", [&id], |r| {
                r.get(0)
            })
            .map_err(internal)?;
        if moves && (next == JobState::InfrastructureFailed || (next == JobState::TimedOut && ran_out)) {
            self.retry_automatically(db, &id, next)?;
        }
        self.touch(job.parse::<JobId>()?);
        Ok(moves)
    }

    fn note_write(&self, started: std::time::Instant, synced: bool) {
        let write_ms = started.elapsed().as_secs_f64() * 1000.0;
        if synced {
            lock(&self.writes).record(self.clock.now_ms(), write_ms);
        }
        self.journal_micros
            .fetch_add((write_ms * 1000.0) as u64, Ordering::Relaxed);
    }

    fn record_observed(&self) -> Result<(), DevqError> {
        let observed = std::mem::take(&mut *lock(&self.observed));
        if observed.confirmed.is_empty()
            && observed.gone.is_empty()
            && observed.moves.is_empty()
            && observed.stopped.is_empty()
            && observed.doubtful.is_empty()
            && observed.reasons.is_empty()
            && observed.unconfirmed.is_empty()
        {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for attempt in observed.confirmed {
            tx.execute(
                "UPDATE attempts SET confirmed = 1 WHERE id = ?1",
                [attempt.to_string()],
            )
            .map_err(internal)?;
        }
        for attempt in observed.gone {
            tx.execute(
                "UPDATE attempts SET gone = 1 WHERE id = ?1",
                [attempt.to_string()],
            )
            .map_err(internal)?;
        }
        for seen in observed.moves {
            let change = Change {
                reason: seen.reason.as_deref(),
                worker: seen.worker.as_deref(),
                outcome: None,
            };
            if let Err(e) = self.advance(&tx, seen.attempt, seen.next, change) {
                tracing::warn!(attempt = %seen.attempt, error = %e, "could not journal what the backend showed");
            }
        }
        for (attempt, nodes) in observed.doubtful {
            store::note_doubtful(&tx, &attempt.to_string(), &nodes)?;
        }
        for (attempt, reason) in observed.reasons {
            store::note_reason(&tx, &attempt.to_string(), &reason)?;
        }
        for (job, name) in observed.unconfirmed {
            if let Err(e) = self.settle_cancel(&tx, &job, &name) {
                tracing::warn!(job = %job.id, error = %e, "could not settle a cancel whose stop never confirmed");
            }
        }
        let mut requeued = false;
        for (stop, outcome) in observed.stopped {
            let attempt = stop.job.attempt.id;
            let now: String = tx
                .query_row("SELECT state FROM attempts WHERE id = ?1", [attempt.to_string()], |r| r.get(0))
                .map_err(internal)?;
            let cancel_asked = now == JobState::CancelRequested.as_str();
            let requeue = stop.intent == "requeue" && !cancel_asked;
            let (state, reason, outcome) = if stop.intent == "requeue" && cancel_asked {
                let message = "cancelled on request";
                (JobState::Cancelled, message, ended(OutcomeKind::Cancelled, None, message))
            } else {
                (stop.state, stop.reason.as_str(), outcome)
            };
            let change = Change {
                reason: Some(reason),
                outcome: Some(outcome),
                ..Change::default()
            };
            match self.advance(&tx, attempt, state, change) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    tracing::warn!(%attempt, error = %e, "could not journal a stop");
                    continue;
                }
            }
            let next = stop.job.attempt.number + 1;
            if requeue && next <= 3 {
                let created = self.insert_attempt(&tx, stop.job.id, next)?;
                tx.execute(
                    "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
                    [stop.job.id.to_string(), created.to_string()],
                )
                .map_err(internal)?;
                requeued = true;
            }
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        if requeued {
            self.wake.notify_one();
        }
        Ok(())
    }

    fn retry_automatically(
        &self,
        db: &Connection,
        attempt: &str,
        ended: JobState,
    ) -> Result<(), DevqError> {
        let (job, number, worker, request): (String, u32, Option<String>, String) = db
            .query_row(
                "SELECT a.job_id, a.number, a.worker_id, j.request
                 FROM attempts a JOIN jobs j ON j.id = a.job_id WHERE a.id = ?1",
                [attempt],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(internal)?;
        let request: JobRequest = serde_json::from_str(&request).map_err(internal)?;
        if ended == JobState::TimedOut && !request.retry_on_timeout {
            return Ok(());
        }
        let limits = &self.config().limits;
        let budget = request.retries.min(limits.max_auto_retries);
        let used: u32 = db
            .query_row(
                "SELECT COUNT(*) FROM attempts WHERE job_id = ?1 AND auto = 1",
                [&job],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if used >= budget || number >= MAX_ATTEMPTS {
            return Ok(());
        }
        for digest in request.snapshot.iter().chain(request.extra_snapshots.values()) {
            if !snapshot_known(db, digest)? {
                return Ok(());
            }
        }
        let now = int(self.clock.now_ms());
        let delay = AUTO_RETRY_BASE_MS << used.min(10);
        let jitter = attempt.bytes().map(i64::from).sum::<i64>() % (delay / 5);
        let mut not_before = now + delay + jitter;
        let mut reason = format!(
            "attempt {} of {}, an automatic retry after {}",
            number + 1,
            budget + 1,
            ended.as_str()
        );
        let mut recent: Vec<i64> = db
            .prepare("SELECT created_ms FROM attempts WHERE auto = 1 AND created_ms > ?1 ORDER BY created_ms")
            .map_err(internal)?
            .query_map([now - AUTO_RETRY_WINDOW_MS], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let per_hour = limits.max_auto_retries_per_hour as usize;
        if recent.len() >= per_hour {
            recent.reverse();
            let frees = recent
                .get(per_hour.saturating_sub(1))
                .map_or(now, |oldest| oldest + AUTO_RETRY_WINDOW_MS);
            not_before = not_before.max(frees);
            reason.push_str(&format!(
                "; {RETRY_BRAKE_REASON} {per_hour} automatic retries an hour (limits.max_auto_retries_per_hour)"
            ));
        }
        let next = self.insert_attempt(db, job.parse()?, number + 1)?;
        db.execute(
            "UPDATE attempts SET auto = 1, not_before_ms = ?2, avoid_worker = ?3, reason = ?4 WHERE id = ?1",
            params![next.to_string(), not_before, worker, reason],
        )
        .map_err(internal)?;
        db.execute(
            "UPDATE events SET reason = ?2 WHERE attempt_id = ?1 AND state = 'queued'",
            params![next.to_string(), reason],
        )
        .map_err(internal)?;
        db.execute(
            "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
            [&job, &next.to_string()],
        )
        .map_err(internal)?;
        tracing::info!(job = %job, attempt = number + 1, "{reason}");
        self.wake.notify_one();
        Ok(())
    }

    fn insert_attempt(
        &self,
        db: &Connection,
        job: JobId,
        number: u32,
    ) -> Result<AttemptId, DevqError> {
        let id = AttemptId::new();
        let now = int(self.clock.now_ms());
        db.execute(
            "INSERT INTO attempts (id, job_id, number, state, created_ms, updated_ms)
             VALUES (?1, ?2, ?3, 'queued', ?4, ?4)",
            params![id.to_string(), job.to_string(), number, now],
        )
        .map_err(internal)?;
        db.execute(
            "INSERT INTO events (id, attempt_id, at_ms, state) VALUES (?1, ?2, ?3, 'queued')",
            params![AttemptId::new().to_string(), id.to_string(), now],
        )
        .map_err(internal)?;
        Ok(id)
    }

    pub fn submit(
        &self,
        who: &Principal,
        request: &JobRequest,
    ) -> Result<SubmitResponse, DevqError> {
        // One connection behind one lock: look up and insert cannot interleave with another submit.
        let mut db = lock(&self.db);
        // Before admission, so a repeat still finds its job after the pool's rules changed.
        if let Some(Record { job, .. }) =
            store::job_by_key(&db, &who.name, &request.idempotency_key)?
        {
            let mut stored = job.request.clone();
            if request.reserve_memory_bytes.is_none() || stored.reserve_memory_bytes.is_none() {
                stored.reserve_memory_bytes = request.reserve_memory_bytes;
            }
            if !stored.alternatives.is_empty() {
                stored.image = request.image.clone();
                stored.platform = request.platform;
            }
            if stored != *request {
                return Err(DevqError::new(
                    ErrorCode::IdempotencyConflict,
                    format!(
                        "idempotency key {:?} was used for a different request (job {})",
                        request.idempotency_key, job.id
                    ),
                ));
            }
            return Ok(SubmitResponse {
                job_id: job.id,
                attempt_id: job.attempt.id,
                state: job.state,
                snapshot: job.request.snapshot,
                deduplicated: true,
                hint: None,
            });
        }
        let (peaks, starved) = store::recent_peaks(&db, &who.name, request, SAMPLE_WINDOW)?;
        let derived = self
            .derived_reserve(request, &peaks)
            .or_else(|| self.without_reserve(request));
        let request = derived.as_ref().unwrap_or(request);
        self.config().admit(request)?;
        let hint = hint_from(&peaks, &starved, request);
        let tx = db.transaction().map_err(internal)?;
        for digest in request.snapshot.iter().chain(request.extra_snapshots.values()) {
            if !snapshot_known(&tx, digest)? {
                return Err(DevqError::new(
                    ErrorCode::SnapshotInvalid,
                    "that snapshot was never staged",
                ));
            }
        }
        let open: u32 = tx
            .query_row(
                "SELECT COUNT(*) FROM jobs j JOIN attempts a ON a.id = j.attempt_id
                 WHERE a.finished_ms IS NULL AND a.gone = 0",
                [],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if open >= self.config().pool.max_accepted_jobs {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
                format!(
                    "the pool already holds {open} unfinished jobs, its limit (pool.max_accepted_jobs); retry in about {RETRY_AFTER_SECONDS}s"
                ),
            ));
        }
        let project = request.project.as_deref().unwrap_or("");
        let held: u32 = tx
            .query_row(
                "SELECT COUNT(*) FROM jobs j JOIN attempts a ON a.id = j.attempt_id
                 WHERE a.finished_ms IS NULL AND a.gone = 0 AND j.principal = ?1
                   AND COALESCE(json_extract(j.request, '$.project'), '') = ?2",
                [who.name.as_str(), project],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if held >= self.config().pool.max_jobs_per_project {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
                format!(
                    "{} already holds {held} unfinished jobs in project {project:?}, its share of the pool (pool.max_jobs_per_project); retry in about {RETRY_AFTER_SECONDS}s",
                    who.name
                ),
            ));
        }
        let job = JobId::new();
        // The job row first, for the foreign key; its attempt id follows in the same transaction.
        tx.execute(
            "INSERT INTO jobs (id, principal, idempotency_key, request, attempt_id, created_ms, cache_key)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6)",
            params![
                job.to_string(),
                who.name,
                request.idempotency_key,
                serde_json::to_string(request).map_err(internal)?,
                int(self.clock.now_ms()),
                request.cache_key,
            ],
        )
        .map_err(internal)?;
        if let Some(key) = &request.cache_key {
            for arch in request.arches() {
                store::check_key_may_run(&tx, &who.name, arch.as_str(), key)?;
                tx.execute(
                    "INSERT INTO cache_keys (principal, platform, key, pr, repo, created_ms, last_used_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                     ON CONFLICT (principal, platform, key) DO UPDATE SET
                        last_used_ms = excluded.last_used_ms,
                        pr = COALESCE(excluded.pr, pr),
                        repo = COALESCE(excluded.repo, repo)",
                    params![
                        who.name,
                        arch.as_str(),
                        key,
                        request.pr.map(int),
                        request.repo,
                        int(self.clock.now_ms()),
                    ],
                )
                .map_err(internal)?;
            }
        }
        let attempt = self.insert_attempt(&tx, job, 1)?;
        tx.execute(
            "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
            [job.to_string(), attempt.to_string()],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(job);
        self.wake.notify_one();
        Ok(SubmitResponse {
            job_id: job,
            attempt_id: attempt,
            state: JobState::Queued,
            snapshot: request.snapshot.clone(),
            deduplicated: false,
            hint,
        })
    }

    pub async fn queue(&self) -> Result<QueueResponse, DevqError> {
        let workers = self.workers().await.workers;
        let (queued, outstanding) = {
            let db = self.readers.get()?;
            let outstanding: Vec<JobState> = JobState::ALL
                .into_iter()
                .filter(|s| s.is_outstanding())
                .collect();
            (
                store::in_states(&db, &[JobState::Queued])?,
                store::in_states(&db, &outstanding)?.len(),
            )
        };
        let mut queued: Vec<JobStatus> = queued.into_iter().map(|r| r.job).collect();
        queued.sort_by_key(|j| std::cmp::Reverse(j.request.priority));
        let head = queued
            .first()
            .map(|j| self.placement_of(j.id, &j.request, Some(1)));
        let mut response = QueueResponse::build(
            &self.config(),
            &workers,
            &queued,
            head,
            outstanding,
            self.clock.now_ms(),
        );
        response.held = self.degraded();
        if let Some((line, slow)) = self.slow_passes() {
            response.slow_passes = Some(line);
            response.slow_pass = Some(slow);
        }
        let (compared, differed) = self.finish.counts();
        response.router = Some(RouterReport {
            router: self.config().pool.router.as_str().into(),
            compared,
            differed,
        });
        Ok(response)
    }

    fn placement_of(&self, job: JobId, request: &JobRequest, queue_position: Option<u32>) -> Placement {
        let arms = request.arms();
        let terms = self.finish.terms_of(job);
        let nodes = lock(&self.seen_workers)
            .iter()
            .map(|w| {
                let arm = arms.iter().find(|a| a.platform == w.platform);
                let mut fit = node_fit(&self.config().pool, w, arm.unwrap_or(&arms[0]));
                fit.finish = terms.iter().find(|(id, _)| *id == w.id).map(|(_, t)| *t);
                fit
            })
            .collect();
        Placement {
            queue_position,
            nodes,
        }
    }

    pub fn status(&self, who: &Principal, job: JobId) -> Result<JobStatus, DevqError> {
        let db = self.readers.get()?;
        let mut status = owned(&db, who, job)?.job;
        if !status.state.is_terminal() {
            let (peaks, starved) =
                store::recent_peaks(&db, &status.principal, &status.request, SAMPLE_WINDOW)?;
            status.hint = hint_from(&peaks, &starved, &status.request);
        }
        if matches!(
            status.state,
            JobState::Queued | JobState::Submitted | JobState::PendingCapacity
        ) {
            let queue_position = if status.state == JobState::Queued {
                let mut queued = store::in_states(&db, &[JobState::Queued])?;
                queued.sort_by_key(|r| std::cmp::Reverse(r.job.request.priority));
                queued
                    .iter()
                    .position(|r| r.job.id == status.id)
                    .and_then(|i| u32::try_from(i + 1).ok())
            } else {
                None
            };
            status.placement = Some(self.placement_of(status.id, &status.request, queue_position));
            if let (Some(position), Some(reason)) = (queue_position, status.reason.as_mut()) {
                *reason = with_position(reason, position);
            }
            if status.state == JobState::Queued {
                if let Some(why) = self.degraded() {
                    status.reason = Some(match status.reason.take() {
                        Some(reason) => format!("{why}; {reason}"),
                        None => why,
                    });
                }
            }
        }
        Ok(status)
    }

    fn derived_reserve(&self, request: &JobRequest, peaks: &[u64]) -> Option<JobRequest> {
        let config = self.config();
        let overcommit = config.pool.max_memory_overcommit;
        if request.reserve_memory_bytes.is_some()
            || overcommit <= 1.0
            || config.pool.derive_reserve != busfactory_devq_core::config::DeriveReserve::Apply
            || self.class_held(request)
            || peaks.len() < DERIVE_AFTER
        {
            return None;
        }
        let limit = request.resources.memory_bytes;
        let wanted = (p95(peaks) as f64 * RESERVE_MARGIN).ceil() as u64;
        let floor = (limit as f64 / overcommit).ceil() as u64;
        let reserve = wanted.max(floor);
        (reserve < limit).then(|| JobRequest {
            reserve_memory_bytes: Some(reserve),
            ..request.clone()
        })
    }

    pub fn list(&self, who: &Principal, query: &ListQuery) -> Result<ListPage, DevqError> {
        let limit = query
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT);
        let owner = (!who.operator).then_some(who.name.as_str());
        let db = self.readers.get()?;
        let mut jobs = store::list(&db, owner, query, limit + 1)?;
        let more = jobs.len() > limit as usize;
        jobs.truncate(limit as usize);
        if jobs.iter().any(|job| job.state == JobState::Queued) {
            let mut queued = store::in_states(&db, &[JobState::Queued])?;
            queued.sort_by_key(|r| std::cmp::Reverse(r.job.request.priority));
            for job in jobs.iter_mut().filter(|job| job.state == JobState::Queued) {
                let position = queued.iter().position(|r| r.job.id == job.id);
                if let (Some(position), Some(reason)) =
                    (position.and_then(|i| u32::try_from(i + 1).ok()), job.reason.as_mut())
                {
                    *reason = with_position(reason, position);
                }
            }
        }
        Ok(ListPage {
            next_cursor: jobs.last().filter(|_| more).map(|j| j.id),
            jobs,
            observed_at_ms: self.clock.now_ms(),
            workers: lock(&self.seen_workers).clone(),
        })
    }

    /// Returns when the job settles or after `timeout_ms`, whichever is first. Never touches the job.
    pub async fn wait(
        &self,
        who: &Principal,
        job: JobId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DevqError> {
        let mut changed = self.watch(job);
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            changed.mark_unchanged();
            let status = self.status(who, job)?;
            let terminal = status.state.is_settled();
            if terminal
                || tokio::time::timeout_at(deadline, changed.changed())
                    .await
                    .is_err()
            {
                return Ok(WaitResponse {
                    job: status,
                    terminal,
                });
            }
        }
    }

    pub async fn wait_change(
        &self,
        who: &Principal,
        job: JobId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DevqError> {
        let mut changed = self.watch(job);
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        let (mut current, mut log) = self.pulse(who, job)?;
        let seen = (current.state, current.attempt.id, log);
        loop {
            let terminal = current.state.is_settled();
            let moved = (current.state, current.attempt.id, log) != seen;
            if terminal || moved || tokio::time::Instant::now() >= deadline {
                return Ok(WaitResponse {
                    job: current,
                    terminal,
                });
            }
            let _ = tokio::time::timeout_at(deadline, changed.changed()).await;
            (current, log) = self.pulse(who, job)?;
        }
    }

    fn pulse(&self, who: &Principal, job: JobId) -> Result<(JobStatus, u64), DevqError> {
        let db = self.readers.get()?;
        let record = owned(&db, who, job)?;
        let last = store::last_log(&db, &record.job.attempt.id.to_string())?;
        let live = lock(&self.live).get(&job).copied().unwrap_or(0);
        Ok((record.job, last.max(live)))
    }

    pub async fn wait_many(
        &self,
        who: &Principal,
        jobs: &[JobId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DevqError> {
        check_job_count(jobs)?;
        let mut changed: Vec<_> = jobs.iter().map(|&job| self.watch(job)).collect();
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            changed.iter_mut().for_each(watch::Receiver::mark_unchanged);
            let waits = jobs
                .iter()
                .map(|&job| {
                    let status = self.status(who, job)?;
                    Ok(WaitResponse {
                        terminal: status.state.is_settled(),
                        job: status,
                    })
                })
                .collect::<Result<Vec<_>, DevqError>>()?;
            let done = if all {
                waits.iter().all(|w| w.terminal)
            } else {
                waits.iter().any(|w| w.terminal)
            };
            let woke =
                futures_util::future::select_all(changed.iter_mut().map(|c| Box::pin(c.changed())));
            if done || tokio::time::timeout_at(deadline, woke).await.is_err() {
                return Ok(WaitManyResponse { jobs: waits, done });
            }
        }
    }

    pub async fn events(
        &self,
        who: &Principal,
        jobs: &[JobId],
        seen: &mut [Told],
        timeout_ms: u64,
    ) -> Result<(Vec<JobEvent>, bool), DevqError> {
        check_job_count(jobs)?;
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            let mut changed: Vec<_> = jobs.iter().map(|&job| self.watch(job)).collect();
            let mut events = Vec::new();
            let mut again = false;
            for (&job, seen) in jobs.iter().zip(seen.iter_mut()) {
                if seen.ended {
                    continue;
                }
                let status = self.status(who, job)?;
                let now = (status.state, status.attempt.number);
                if seen.state != Some(now) {
                    if seen.state.is_some_and(|(_, number)| number != now.1) {
                        seen.cursor = 0;
                    }
                    seen.state = Some(now);
                    events.push(JobEvent::State {
                        job: Box::new(status.clone()),
                    });
                }
                loop {
                    let page = self.logs(who, job, seen.cursor, MAX_LOG_PAGE_BYTES).await?;
                    seen.cursor = page.next_cursor;
                    let more = !page.chunks.is_empty();
                    events.extend(
                        page.chunks
                            .into_iter()
                            .map(|chunk| JobEvent::Log { job, chunk }),
                    );
                    if page.eof {
                        if status.state.is_settled() {
                            seen.ended = true;
                            events.push(JobEvent::End { job });
                        } else {
                            again = true;
                        }
                        break;
                    }
                    if !more {
                        break;
                    }
                }
            }
            let finished = seen.iter().all(|s| s.ended);
            if !events.is_empty() || finished {
                return Ok((events, finished));
            }
            if again {
                continue;
            }
            let woke =
                futures_util::future::select_all(changed.iter_mut().map(|c| Box::pin(c.changed())));
            if tokio::time::timeout_at(deadline, woke).await.is_err() {
                return Ok((events, false));
            }
        }
    }

    async fn watch_output(&self) {
        if self.config().server.worker_url.is_some() {
            return;
        }
        let watched: Vec<JobId> = lock(&self.changed)
            .iter()
            .filter(|(_, channel)| channel.receiver_count() > 0)
            .map(|(&job, _)| job)
            .collect();
        lock(&self.live).retain(|job, _| watched.contains(job));
        for job in watched {
            let record = self.readers.get().and_then(|db| store::job(&db, job));
            let Ok(Some(record)) = record else { continue };
            if !record.confirmed || record.job.state.is_settled() {
                continue;
            }
            let name = service_name(&self.config().pool.name, job, record.job.attempt.number);
            let Ok((chunks, _)) = self.output(&name).await else {
                continue;
            };
            let end = chunks.last().map_or(0, |c| c.seq);
            let before = lock(&self.live).insert(job, end).unwrap_or(0);
            if end > before {
                self.touch(job);
            }
        }
    }

    /// Output of the latest attempt after `cursor`, from the journal. A pool without runners has
    /// nothing there before collection, so until then the engine's own copy is read.
    pub async fn logs(
        &self,
        who: &Principal,
        job: JobId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DevqError> {
        let max = max_bytes.min(MAX_LOG_PAGE_BYTES) as usize;
        let (record, (mut page, mut end, mut truncated)) = {
            let db = self.readers.get()?;
            let record = owned(&db, who, job)?;
            let kept = store::logs(
                &db,
                self.config().server.blob_dir(),
                &record.job.attempt.id.to_string(),
                cursor,
                max,
            )?;
            (record, kept)
        };
        let settled = record.job.state.is_settled();
        let engine_only = self.config().server.worker_url.is_none();
        if engine_only && end == 0 && !settled && record.confirmed {
            let name = service_name(&self.config().pool.name, job, record.job.attempt.number);
            let (live, cut) = self.output(&name).await.map_err(|e| {
                DevqError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("cannot read the output now: {e}"),
                )
            })?;
            end = live.last().map_or(0, |c| c.seq);
            truncated = cut;
            let mut left = max;
            for chunk in live.into_iter().filter(|c| c.seq > cursor) {
                if chunk.data.len() > left && !page.is_empty() {
                    break;
                }
                left = left.saturating_sub(chunk.data.len());
                page.push(chunk);
            }
        }
        let next_cursor = page.last().map_or(cursor, |c| c.seq);
        Ok(LogPage {
            eof: settled && next_cursor >= end,
            chunks: page,
            next_cursor,
            truncated,
        })
    }

    /// A task's output up to the pool's log limit, and whether the limit cut it.
    async fn output(&self, name: &str) -> Result<(Vec<LogChunk>, bool), BackendError> {
        let limit = parse_bytes(&self.config().limits.max_log_per_job).unwrap_or(0);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        // Ask for a little more than is kept, so a cut shows.
        let ask = u32::try_from(limit.saturating_add(64 * 1024)).unwrap_or(u32::MAX);
        let mut chunks = self.backend.logs(name, ask).await?;
        let mut size = 0usize;
        let kept = chunks
            .iter()
            .take_while(|c| {
                size = size.saturating_add(c.data.len());
                size <= limit
            })
            .count();
        let cut = kept < chunks.len();
        chunks.truncate(kept);
        Ok((chunks, cut))
    }

    /// A queued job is cancelled on the spot; anything that may hold a service stays
    /// `cancel_requested` until the backend confirms it is gone.
    pub fn cancel(&self, who: &Principal, job: JobId) -> Result<CancelResponse, DevqError> {
        self.cancel_with(who, job, None)
    }

    pub(crate) fn cancel_with(
        &self,
        who: &Principal,
        job: JobId,
        reason: Option<&str>,
    ) -> Result<CancelResponse, DevqError> {
        let db = lock(&self.db);
        let record = owned(&db, who, job)?;
        let attempt = record.job.attempt.id;
        let queued = record.job.state == JobState::Queued;
        self.advance(
            &db,
            attempt,
            JobState::CancelRequested,
            Change {
                reason,
                ..Change::default()
            },
        )?;
        if queued {
            let outcome = ended(
                OutcomeKind::Cancelled,
                None,
                reason.unwrap_or("cancelled before it was submitted"),
            );
            self.advance(
                &db,
                attempt,
                JobState::Cancelled,
                Change {
                    outcome: Some(outcome),
                    reason,
                    ..Change::default()
                },
            )?;
        }
        let state = owned(&db, who, job)?.job.state;
        drop(db);
        self.wake.notify_one();
        Ok(CancelResponse { job_id: job, state })
    }

    pub async fn cancel_force(
        &self,
        who: &Principal,
        job: JobId,
    ) -> Result<CancelResponse, DevqError> {
        let record = owned(&*self.readers.get()?, who, job)?;
        let status = record.job;
        if status.state.is_terminal() || status.state == JobState::Queued {
            return self.cancel(who, job);
        }
        let attempt = status.attempt.id;
        self.audit(&who.name, "cancel_force", &job.to_string(), serde_json::json!({ "state": status.state.as_str() }));
        {
            let db = lock(&self.db);
            self.advance(&db, attempt, JobState::CancelRequested, Change::default())?;
        }
        let name = service_name(&self.config().pool.name, job, status.attempt.number);
        lock(&self.holding).remove(&name);
        let outcome = ended(OutcomeKind::Cancelled, None, "cancelled on request");
        let stopped = self
            .stop(&name, attempt, JobState::Cancelled, "cancelled on request", outcome)
            .await;
        if let Err(e) = stopped {
            tracing::warn!(job = %job, error = %e, "settling a forced cancel the backend could not confirm");
            for left in self.backend.leftovers().await.unwrap_or_default() {
                if left.service != name {
                    continue;
                }
                match self.backend.remove_container(&left.worker, &left.container).await {
                    Ok(()) => tracing::info!(job = %job, worker = %left.worker, "removed the leftover container"),
                    Err(e) => tracing::warn!(job = %job, worker = %left.worker, error = %e, "could not remove the leftover container"),
                }
            }
            self.settle_cancel(&lock(&self.db), &status, &name)?;
        }
        self.wake.notify_one();
        let state = owned(&*self.readers.get()?, who, job)?.job.state;
        Ok(CancelResponse { job_id: job, state })
    }

    pub async fn release_cancel(&self, who: &Principal, job: JobId) -> Result<(), DevqError> {
        let status = owned(&*self.readers.get()?, who, job)?.job;
        if status.state != JobState::CancelRequested {
            return Ok(());
        }
        self.backend.health().await.map_err(backend_error)?;
        let name = service_name(&self.config().pool.name, job, status.attempt.number);
        lock(&self.holding).remove(&name);
        let outcome = ended(OutcomeKind::Cancelled, None, "cancelled on request");
        let stopped = self
            .stop(&name, status.attempt.id, JobState::Cancelled, "cancelled on request", outcome)
            .await;
        if stopped.is_err() {
            self.settle_cancel(&lock(&self.db), &status, &name)?;
        }
        Ok(())
    }

    pub fn retry(
        &self,
        who: &Principal,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DevqError> {
        let mut db = lock(&self.db);
        let status = owned(&db, who, job)?.job;
        if !status.state.is_settled() {
            return Err(DevqError::new(
                ErrorCode::InvalidState,
                format!(
                    "job {job} is still {}; cancel it or wait for it before a retry",
                    status.state.as_str()
                ),
            ));
        }
        let unknown = status.state == JobState::OutcomeUnknown;
        if unknown && !acknowledge_unknown {
            return Err(DevqError::new(
                ErrorCode::RetryNeedsAcknowledge,
                format!("the outcome of job {job} is unknown and the command may already have run; acknowledge that to retry"),
            ));
        }
        let digests = status
            .request
            .snapshot
            .iter()
            .chain(status.request.extra_snapshots.values());
        for digest in digests {
            if !snapshot_known(&db, digest)? {
                return Err(DevqError::new(
                    ErrorCode::SnapshotExpired,
                    "the job's snapshot has expired; submit it again",
                ));
            }
        }
        let number = status.attempt.number + 1;
        if number > MAX_ATTEMPTS {
            return Err(DevqError::new(
                ErrorCode::InvalidState,
                format!("job {job} is out of attempts"),
            ));
        }
        let tx = db.transaction().map_err(internal)?;
        let attempt = self.insert_attempt(&tx, job, number)?;
        tx.execute(
            "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
            [job.to_string(), attempt.to_string()],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        if let Err(e) = audit::record(
            &db,
            self.clock.now_ms(),
            &who.name,
            "retry",
            &job.to_string(),
            serde_json::json!({ "attempt": number, "acknowledged_unknown": unknown }),
        ) {
            tracing::warn!(error = %e, "could not record the retry in the audit");
        }
        drop(db);
        self.touch(job);
        self.wake.notify_one();
        Ok(RetryResponse {
            job_id: job,
            attempt_id: attempt,
            attempt_number: number,
            previous_attempt_id: status.attempt.id,
            previous_outcome_unknown: unknown,
        })
    }

    pub fn health(&self) -> HealthResponse {
        let backend_error = lock(&self.backend_error).clone();
        HealthResponse {
            pool: self.config().pool.name.clone(),
            api_version: API_VERSION.into(),
            backend_healthy: backend_error.is_none(),
            backend_error,
        }
    }

    fn placed(&self) -> Vec<Record> {
        let outstanding: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        self.readers
            .get()
            .and_then(|db| store::in_states(&db, &outstanding))
            .unwrap_or_default()
    }

    fn overlay_disk(&self, workers: &mut [WorkerInfo], placed: &[Record]) {
        let config = self.config();
        let limits = &config.limits;
        let floor_bytes = parse_bytes(&limits.disk_floor_bytes).unwrap_or(0);
        for w in workers {
            let budget = [w.display_name(), w.hostname.as_str(), w.id.as_str()]
                .into_iter()
                .find_map(|name| config.nodes.get(name))
                .and_then(|node| parse_bytes(node.disk.as_deref()?).ok());
            let reserved: u64 = placed
                .iter()
                .map(|r| &r.job)
                .filter(|job| job.attempt.worker_id.as_deref() == Some(w.id.as_str()))
                .filter_map(|job| job.request.disk_bytes)
                .sum();
            let seen = w.disk.unwrap_or_default();
            if budget.is_none() && reserved == 0 && seen.free.is_none() && seen.total.is_none() {
                continue;
            }
            let disk = DiskInfo {
                budget,
                reserved,
                ..seen
            };
            w.disk = Some(disk);
            if w.availability == Availability::Ready {
                if let Some(why) = disk.below_floor(limits.disk_floor_percent, floor_bytes) {
                    w.availability = Availability::Draining;
                    w.availability_reason.get_or_insert(why);
                }
            }
        }
    }

    async fn pool_workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        Ok(self.with_disk(self.with_loads(self.backend.workers().await?)))
    }

    fn with_disk(&self, mut workers: Vec<WorkerInfo>) -> Vec<WorkerInfo> {
        let placed = self.placed();
        self.overlay_disk(&mut workers, &placed);
        workers
    }

    pub async fn pool_status(&self) -> PoolStatus {
        let reply = self.workers().await;
        let now = self.clock.now_ms();
        let mut status = self.measure(now).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not measure the pool");
            PoolStatus::default()
        });
        status.observed_at_ms = now;
        status.stuck_removals = lock(&self.unremoved)
            .values()
            .filter(|since| removal::is_stuck(**since, now))
            .count() as u64;
        status.pass_duration_ms = *lock(&self.last_pass_ms);
        status.workers = reply.workers.iter().map(pool::worker_use).collect();
        status
    }

    pub fn report_load(&self, node: &str, load: NodeLoad) {
        lock(&self.loads).insert(node.to_string(), (load, self.clock.now_ms()));
    }

    pub fn report_hardware(&self, node: &str, hardware: Hardware) {
        const MAX_NODES: usize = 256;
        let mut known = lock(&self.hardware);
        if known.len() < MAX_NODES || known.contains_key(node) {
            known.insert(node.to_string(), hardware.bounded());
        }
    }

    fn with_loads(&self, mut workers: Vec<WorkerInfo>) -> Vec<WorkerInfo> {
        let now = self.clock.now_ms();
        let held = self.gpus_held().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not count the GPUs held");
            HashMap::new()
        });
        let reports = lock(&self.gpu_reports).clone();
        let placed = self.placed();
        let heavy_used = self.heavy_in_use(&placed, &workers);
        let unreported_max_jobs = self.config().pool.unreported_max_jobs;
        let loads = lock(&self.loads);
        let mut hold_changes = Vec::new();
        let hardware = {
            let mut known = lock(&self.hardware);
            known.retain(|node, _| workers.iter().any(|w| &w.id == node || &w.hostname == node));
            known.clone()
        };
        for worker in &mut workers {
            let fresh = loads
                .get(&worker.id)
                .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS);
            worker.load = fresh.map(|(load, _)| *load);
            let jobs = placed
                .iter()
                .filter(|r| r.job.attempt.worker_id.as_deref() == Some(worker.id.as_str()))
                .count() as u32;
            let unreported = unreported_wait_words(&worker.hostname, worker.load.is_none(), jobs, unreported_max_jobs);
            let threads = hardware
                .get(&worker.id)
                .or_else(|| hardware.get(&worker.hostname))
                .and_then(Hardware::threads);
            let pressure_held = self.pressure_held(worker.load.as_ref(), threads);
            hold_changes.extend(self.hold_log.observe(&worker.id, pressure_held.as_deref(), worker.load.as_ref(), now));
            worker.held_back = pressure_held.or(unreported).or_else(|| {
                let (key, slots, group) = self.disk_seat(worker);
                let used = heavy_used.get(&key).copied().unwrap_or(0);
                slots.filter(|slots| used >= *slots).map(|slots| {
                    disk_wait_words(&worker.hostname, used, slots, group.as_deref(), worker.load.map(|l| l.io_pct))
                })
            });
            let config = self.config();
            let declared = config
                .nodes
                .get(&worker.hostname)
                .or_else(|| config.nodes.get(&worker.id));
            worker.labels = declared.map(|n| n.labels.clone()).unwrap_or_default();
            worker.exclusive = declared.map(|n| n.exclusive.clone()).unwrap_or_default();
            worker.hardware = hardware
                .get(&worker.id)
                .or_else(|| hardware.get(&worker.hostname))
                .cloned();
            let engines = &config.pool.node_engines;
            worker.declared = Some(DeclaredNode {
                disk: declared.and_then(|n| n.disk.clone()),
                disk_slots: match declared.and_then(|n| n.disk_group.as_ref()) {
                    Some(group) => config.disk_groups.get(group).map(|g| g.disk_slots),
                    None => declared.and_then(|n| n.disk_slots),
                },
                disk_group: declared.and_then(|n| n.disk_group.clone()),
                work_volume: declared.and_then(|n| n.work_volume.as_ref()).map(|options| {
                    match (options.get("type").map(String::as_str), options.contains_key("device")) {
                        (Some("none") | None, true) => "bind mount".to_owned(),
                        (Some(kind), _) => kind.to_owned(),
                        (None, false) => options.get("driver").cloned().unwrap_or_else(|| "set".to_owned()),
                    }
                }),
                engine_tunnel: engines.contains_key(&worker.hostname) || engines.contains_key(&worker.id),
                gpus: declared.map_or(0, |n| n.gpus),
            });
            let wanted = declared.map_or(0, |n| n.gpus);
            let advertised = worker.gpus.total;
            let total = if wanted == 0 {
                advertised
            } else {
                advertised.min(wanted)
            };
            worker.gpus = Gpus {
                total,
                reserved: held.get(&worker.id).copied().unwrap_or(0),
                problem: (advertised < wanted)
                    .then(|| format!("declared {wanted}, Swarm advertises {advertised}")),
                unhealthy: reports
                    .get(&worker.id)
                    .filter(|(_, at)| now.saturating_sub(*at) <= GPU_REPORT_TTL_MS)
                    .and_then(|(probe, _)| {
                        probe.error.clone().or_else(|| {
                            (probe.cards.len() < total as usize).then(|| {
                                format!("the probe saw {} of {total} cards", probe.cards.len())
                            })
                        })
                    }),
            };
        }
        drop(loads);
        for (kind, node, detail) in hold_changes {
            self.audit("coordinator", kind, &node, detail);
        }
        workers
    }

    pub fn report_gpu(&self, node: &str, probe: GpuProbe) {
        lock(&self.gpu_reports).insert(node.to_string(), (probe, self.clock.now_ms()));
    }

    fn pressure_held(&self, load: Option<&NodeLoad>, threads: Option<u32>) -> Option<String> {
        load.and_then(|load| self.config().pool.holds_back(load, threads))
            .map(|why| {
                if why.starts_with("io ") {
                    format!("waits for disk ({why})")
                } else {
                    why
                }
            })
    }

    fn disk_seat(&self, worker: &WorkerInfo) -> (String, Option<u32>, Option<String>) {
        let config = self.config();
        let declared = config
            .nodes
            .get(&worker.hostname)
            .or_else(|| config.nodes.get(&worker.id));
        match declared.and_then(|n| n.disk_group.clone()) {
            Some(group) => {
                let slots = config.disk_groups.get(&group).map(|g| g.disk_slots);
                (format!("group {group}"), slots, Some(group))
            }
            None => (worker.id.clone(), declared.and_then(|n| n.disk_slots), None),
        }
    }

    fn is_heavy(&self, job: &JobStatus) -> bool {
        job.request
            .profile
            .as_deref()
            .and_then(|name| self.config().profile(name).ok())
            .is_none_or(|profile| profile.disk_use == DiskUse::Heavy)
    }

    fn heavy_in_use(&self, placed: &[Record], workers: &[WorkerInfo]) -> HashMap<String, u32> {
        let mut used = HashMap::new();
        for Record { job, .. } in placed {
            let Some(worker) = job
                .attempt
                .worker_id
                .as_deref()
                .and_then(|id| workers.iter().find(|w| w.id == id))
            else {
                continue;
            };
            if self.is_heavy(job) {
                *used.entry(self.disk_seat(worker).0).or_insert(0) += 1;
            }
        }
        used
    }

    fn gpus_held(&self) -> Result<HashMap<String, u32>, DevqError> {
        let db = self.readers.get()?;
        let outstanding: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let mut held = HashMap::new();
        for Record { job, .. } in store::in_states(&db, &outstanding)? {
            if let Some(id) = job.attempt.worker_id {
                *held.entry(id).or_insert(0) += job.request.gpus;
            }
        }
        Ok(held)
    }

    /// What the backend says now, else the last list it gave, marked unhealthy.
    pub async fn workers(&self) -> WorkersResponse {
        let seen = lock(&self.seen_workers).clone();
        let last_pass = seen.iter().map(|w| w.observed_at_ms).max();
        let (workers, backend_error, now) = match last_pass {
            Some(at) => (seen, lock(&self.backend_error).clone(), at),
            None => match self.pool_workers().await {
                Ok(workers) => {
                    *lock(&self.seen_workers) = workers.clone();
                    if let Err(e) = self.observe_nodes(&workers, self.clock.now_ms()) {
                        tracing::warn!(error = %e, "could not journal the nodes");
                    }
                    (workers, None, self.clock.now_ms())
                }
                Err(e) => (seen, Some(e.message), self.clock.now_ms()),
            },
        };
        let seen = workers.clone();
        let (gone, pool_now, pool_peak_24h) = self.node_summary(&workers, now).unwrap_or_default();
        WorkersResponse {
            workers,
            observed_at_ms: now,
            backend_healthy: backend_error.is_none(),
            backend_error,
            gone,
            pool_now,
            pool_peak_24h,
            degraded: busfactory_devq_core::pool_watch::degraded(&self.expected(), &seen),
            sweeps: lock(&self.last_sweeps).values().cloned().collect(),
            reapable: lock(&self.reaping).found(),
            limits: {
                let config = self.config();
                let pool = &config.pool;
                Some(PoolLimits {
                    max_cpu_pressure: pool.max_cpu_pressure,
                    max_io_pressure: pool.max_io_pressure,
                    max_memory_pressure: pool.max_memory_pressure,
                    unreported_max_jobs: pool.unreported_max_jobs,
                })
            },
        }
    }

    fn news(&self, key: &str, text: &str) -> bool {
        lock(&self.warned).insert(key.to_string(), text.to_string()).as_deref() != Some(text)
    }

    fn settled(&self, key: &str) {
        lock(&self.warned).remove(key);
    }

    /// Checks an uploaded snapshot against its digest, the limits and every file's hash, then
    /// journals it: `archive` is a finished file inside the state directory, which moves to its
    /// content address. A refusal records nothing, so no job can name it. This reads the whole
    /// archive; call it off the async workers.
    pub fn stage(
        &self,
        digest: &str,
        manifest: &SnapshotManifest,
        archive: &Path,
        bytes: u64,
    ) -> Result<StageResponse, DevqError> {
        let limits = SnapshotLimits {
            max_bytes: parse_bytes(&self.config().limits.max_snapshot)?,
            ..SnapshotLimits::default()
        };
        unpack(archive, manifest, digest, None, &limits)?;
        let dir = self.config().server.blob_dir().join("snapshots");
        let io = |e: std::io::Error| {
            DevqError::new(ErrorCode::Internal, format!("storing the snapshot: {e}"))
        };
        let db = lock(&self.db);
        let already_present = snapshot_known(&db, digest)?;
        if already_present {
            // Staged again, so about to be submitted: its retention starts over.
            db.execute(
                "UPDATE snapshots SET created_ms = ?2 WHERE digest = ?1",
                params![digest, int(self.clock.now_ms())],
            )
            .map_err(internal)?;
        } else {
            let json = serde_json::to_vec(manifest).map_err(internal)?;
            std::fs::write(dir.join(format!("{digest}.json")), json).map_err(io)?;
            std::fs::rename(archive, dir.join(format!("{digest}.tar.zst"))).map_err(io)?;
            db.execute(
                "INSERT INTO snapshots (digest, bytes, created_ms) VALUES (?1, ?2, ?3)",
                params![digest, int(bytes), int(self.clock.now_ms())],
            )
            .map_err(internal)?;
        }
        Ok(StageResponse {
            digest: digest.to_string(),
            already_present,
        })
    }

    pub fn has_snapshot(&self, digest: &str) -> Result<bool, DevqError> {
        snapshot_known(&*self.readers.get()?, digest)
    }

    /// Where uploads are written before [`Self::stage`] takes them.
    pub fn staging_dir(&self) -> PathBuf {
        self.config().server.blob_dir().join("staging")
    }

    pub fn journal_commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed)
    }

    pub async fn reconcile(&self) -> Result<(), DevqError> {
        let started = std::time::Instant::now();
        let calls = self.backend.calls();
        let journal_before = self.journal_micros.load(Ordering::Relaxed);
        let commits_before = self.journal_commits();
        let mut timings: Vec<(Phase, u64)> = Vec::new();
        let result = self.pass(started, &mut timings).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        *lock(&self.last_pass_ms) = Some(duration_ms);
        self.note_pass(duration_ms);
        let slowest_call = self.backend.take_slowest_call();
        let slow = (duration_ms >= self.config().limits.pass_budget_ms).then(|| {
            let timed = |wanted: Phase| {
                timings
                    .iter()
                    .filter(|(phase, _)| *phase == wanted)
                    .map(|(_, ms)| *ms)
                    .sum()
            };
            let slowest = budget::slowest(&timings);
            busfactory_devq_core::slow_pass::SlowPass {
                duration_ms,
                slowest_phase: slowest.map(|(phase, _)| format!("{phase:?}").to_lowercase()),
                slowest_phase_ms: slowest.map(|(_, ms)| ms),
                lock_ms: timed(Phase::Lock),
                health_ms: timed(Phase::Health),
                snapshot_ms: timed(Phase::Snapshot),
                slowest_call: slowest_call.as_ref().map(|(name, _)| name.clone()),
                slowest_call_ms: slowest_call.as_ref().map(|(_, ms)| *ms),
                io_pressure_hundredths: std::fs::read_to_string("/proc/pressure/io")
                    .ok()
                    .and_then(|text| busfactory_devq_core::journal_disk::parse_io_pressure_avg10(&text))
                    .map(|percent| (percent * 100.0).round() as u32),
            }
        });
        self.track_budget(slow.clone());
        let backend_calls = self.backend.calls().saturating_sub(calls);
        let journal_commits = self.journal_commits().saturating_sub(commits_before);
        let journal_ms = self
            .journal_micros
            .load(Ordering::Relaxed)
            .saturating_sub(journal_before)
            / 1000;
        if let Some(slow) = slow {
            tracing::warn!(
                duration_ms,
                backend_calls,
                journal_ms,
                journal_commits,
                slowest_phase = ?slow.slowest_phase,
                slowest_ms = slow.slowest_phase_ms,
                lock_ms = slow.lock_ms,
                health_ms = slow.health_ms,
                snapshot_ms = slow.snapshot_ms,
                slowest_call = ?slow.slowest_call,
                slowest_call_ms = slow.slowest_call_ms,
                io_pressure_hundredths = ?slow.io_pressure_hundredths,
                "reconcile pass was slow"
            );
        } else {
            tracing::debug!(duration_ms, backend_calls, journal_ms, journal_commits, "reconcile pass");
        }
        match self.degraded() {
            Some(why) if self.news("degraded", &why) => tracing::warn!("{why}"),
            Some(_) => {}
            None => self.settled("degraded"),
        }
        result
    }

    async fn watch_membership(&self) {
        let now = self.clock.now_ms();
        {
            let mut last = lock(&self.last_membership_ms);
            if last.is_some_and(|t| now.saturating_sub(t) < MEMBERSHIP_EVERY_MS) {
                return;
            }
            *last = Some(now);
        }
        let workers = lock(&self.seen_workers).clone();
        if let Err(e) = self.observe_nodes(&workers, now) {
            tracing::warn!(error = %e, "could not journal the nodes");
        }
    }

    async fn pass(
        &self,
        started: std::time::Instant,
        timings: &mut Vec<(Phase, u64)>,
    ) -> Result<(), DevqError> {
        let waiting = std::time::Instant::now();
        let _one = self.tick.lock().await;
        timings.push((Phase::Lock, elapsed_ms(waiting)));
        self.backend.take_slowest_call();
        let seq = self.pass_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let budget = Duration::from_millis(self.config().limits.pass_budget_ms);
        let asked = std::time::Instant::now();
        let health = self.backend.health().await;
        timings.push((Phase::Health, elapsed_ms(asked)));
        {
            let mut error = lock(&self.backend_error);
            let now = health.as_ref().err().map(|e| e.message.clone());
            if *error != now {
                *error = now;
                self.touch_all();
            }
        }
        if health.is_err() {
            for phase in [Phase::Expire, Phase::Gc] {
                self.run_phase(phase, seq, timings, &[], &HashMap::new())
                    .await?;
            }
            return Ok(());
        }
        let listing = std::time::Instant::now();
        let snapshot = self.backend.snapshot().await;
        timings.push((Phase::Snapshot, elapsed_ms(listing)));
        let snapshot = snapshot.map_err(backend_error)?;
        let followed = std::time::Instant::now();
        let outstanding: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let records = store::in_states(&*self.readers.get()?, &outstanding)?;
        let workers = self.with_disk(self.with_loads(snapshot.workers));
        *lock(&self.seen_workers) = workers.clone();
        let services: HashMap<String, ServiceObservation> = snapshot
            .services
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();
        *lock(&self.live_services) = services.keys().cloned().collect();
        let mut stops = Vec::new();
        for record in records {
            let key = record.job.id.to_string();
            let name = service_name(
                &self.config().pool.name,
                record.job.id,
                record.job.attempt.number,
            );
            let decided = stops.len();
            match self
                .follow(&record, &workers, services.get(&name).cloned(), &mut stops)
                .await
            {
                Ok(()) if stops.len() > decided => {}
                Ok(()) => self.settled(&key),
                Err(e) => {
                    let pending = self.removal_pending(&name);
                    if self.news(&key, &format!("{pending} {}", e.message)) {
                        if pending {
                            tracing::debug!(job = %record.job.id, error = %e, "the job's service is still being removed");
                        } else {
                            tracing::warn!(job = %record.job.id, error = %e, "could not follow the job");
                        }
                    }
                }
            }
        }
        if let Err(e) = self.carry_out(stops).await {
            tracing::warn!(error = %e, "could not journal what this pass decided to stop");
        }
        self.record_observed()?;
        timings.push((Phase::Follow, elapsed_ms(followed)));
        let dispatched = std::time::Instant::now();
        let placed = self.dispatch(&workers).await;
        timings.push((Phase::Dispatch, elapsed_ms(dispatched)));
        let ran_before: Vec<(Phase, u64)> = lock(&self.phase_ran)
            .iter()
            .map(|(phase, at)| (*phase, *at))
            .collect();
        for (ran, phase) in budget::oldest_deferred_first(&ran_before)
            .into_iter()
            .enumerate()
        {
            if ran > 0 && started.elapsed() >= budget {
                break;
            }
            self.run_phase(phase, seq, timings, &workers, &services)
                .await?;
        }
        placed
    }

    async fn run_phase(
        &self,
        phase: Phase,
        seq: u64,
        timings: &mut Vec<(Phase, u64)>,
        workers: &[WorkerInfo],
        services: &HashMap<String, ServiceObservation>,
    ) -> Result<(), DevqError> {
        lock(&self.phase_ran).insert(phase, seq);
        let began = std::time::Instant::now();
        let result = match phase {
            Phase::Expire => self.expire_queued(),
            Phase::Gc => {
                let expired = self.gc().unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "retention pass failed");
                    Vec::new()
                });
                self.remove_expired(expired, services).await
            }
            Phase::Prepull => {
                self.prepull(workers).await;
                Ok(())
            }
            Phase::Membership => {
                self.watch_membership().await;
                Ok(())
            }
            Phase::Sweep => {
                let swept = self.sweep(services.values().cloned().collect()).await;
                if let Err(e) = self.backend.settle_work_volumes().await {
                    tracing::warn!(error = %e, "work volumes of finished jobs are still waiting to be removed");
                }
                swept
            }
            Phase::Cleanup => {
                self.cleanup_pass().await;
                Ok(())
            }
            Phase::Watch => {
                self.watch_pool(workers).await;
                self.watch_output().await;
                Ok(())
            }
            Phase::Follow | Phase::Dispatch | Phase::Lock | Phase::Health | Phase::Snapshot => Ok(()),
        };
        timings.push((phase, elapsed_ms(began)));
        result
    }

    async fn remove_expired(
        &self,
        expired: Vec<String>,
        services: &HashMap<String, ServiceObservation>,
    ) -> Result<(), DevqError> {
        for name in expired {
            if let Some(seen) = services.get(&name) {
                if !self.journalled(seen)? {
                    continue;
                }
            }
            match self.remove(&name).await {
                Ok(()) => self.settled(&name),
                Err(e) => {
                    if self.news(&name, &e.message) {
                        tracing::warn!(service = %name, error = %e, "could not tidy an expired attempt");
                    }
                }
            }
        }
        Ok(())
    }

    async fn prepull(&self, workers: &[WorkerInfo]) {
        let mut busy: HashSet<String> = lock(&self.pulls)
            .iter()
            .filter(|(_, done)| !**done)
            .map(|((_, worker), _)| worker.clone())
            .collect();
        for worker in workers.iter().filter(|w| {
            self.config().limits.prepull_images
                && w.eligible
                && w.availability == Availability::Ready
        }) {
            for image in self
                .config()
                .images
                .values()
                .filter(|i| i.platform == worker.platform)
            {
                let key = (image.reference.clone(), worker.id.clone());
                let known = lock(&self.pulls).get(&key).copied();
                if known == Some(true) || (known.is_none() && busy.contains(&worker.id)) {
                    continue;
                }
                match self.backend.prepull(&image.reference, &worker.id).await {
                    Ok(Pull::Pulled) => {
                        lock(&self.pulls).insert(key, true);
                        busy.remove(&worker.id);
                    }
                    Ok(Pull::Pulling) => {
                        lock(&self.pulls).insert(key, false);
                        busy.insert(worker.id.clone());
                    }
                    Ok(Pull::Failed(why)) => {
                        tracing::warn!(image = %image.reference, worker = %worker.hostname, error = %why, "could not pull an approved image ahead; the first job there will pull it");
                        lock(&self.pulls).insert(key, true);
                        busy.remove(&worker.id);
                    }
                    Err(e)
                        if self.news(
                            &format!("pull {} {}", image.reference, worker.id),
                            &e.message,
                        ) =>
                    {
                        tracing::warn!(image = %image.reference, worker = %worker.hostname, error = %e, "could not pull an approved image ahead");
                    }
                    Err(_) => {}
                }
            }
        }
    }

    fn queue_expired(&self, job: &JobStatus) -> bool {
        let limit = job
            .request
            .queue_timeout_seconds
            .unwrap_or(self.config().limits.queue_timeout_seconds);
        self.clock
            .now_ms()
            .saturating_sub(job.attempt.created_at_ms)
            >= limit.saturating_mul(1000)
    }

    fn expire_queued(&self) -> Result<(), DevqError> {
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for Record { job, .. } in store::in_states(&tx, &[JobState::Queued])? {
            if self.queue_expired(&job) {
                let message = "waited longer than its queue timeout";
                let outcome = ended(
                    OutcomeKind::TimedOut,
                    Some(ErrorCode::QueueTimeout),
                    message,
                );
                let change = Change {
                    reason: Some(message),
                    outcome: Some(outcome),
                    ..Change::default()
                };
                self.advance(&tx, job.attempt.id, JobState::TimedOut, change)?;
            }
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }

    fn confirm(&self, attempt: AttemptId) -> Result<(), DevqError> {
        lock(&self.db)
            .execute(
                "UPDATE attempts SET confirmed = 1 WHERE id = ?1",
                [attempt.to_string()],
            )
            .map_err(internal)?;
        Ok(())
    }

    fn finish(
        &self,
        attempt: AttemptId,
        state: JobState,
        reason: &str,
        outcome: JobOutcome,
    ) -> Result<(), DevqError> {
        let change = Change {
            reason: Some(reason),
            outcome: Some(outcome),
            ..Change::default()
        };
        self.advance(&lock(&self.db), attempt, state, change)
            .map(drop)
    }

    async fn stop(
        &self,
        name: &str,
        attempt: AttemptId,
        state: JobState,
        reason: &str,
        outcome: JobOutcome,
    ) -> Result<(), DevqError> {
        let id = attempt.to_string();
        store::keep_intent(&lock(&self.db), &id, &format!("stop:{}", state.as_str()))?;
        if let Err(e) = self.keep_output(attempt, name).await {
            tracing::warn!(service = %name, error = %e, "stopping without its output");
        }
        match self.removed(name, attempt, outcome).await {
            Ok(outcome) => self.finish(attempt, state, reason, outcome),
            Err((e, doubtful)) => {
                if !doubtful.is_empty() {
                    store::note_doubtful(&lock(&self.db), &id, &doubtful)?;
                }
                Err(e)
            }
        }
    }

    async fn removed(
        &self,
        name: &str,
        attempt: AttemptId,
        mut outcome: JobOutcome,
    ) -> Result<JobOutcome, (DevqError, Vec<String>)> {
        let worker = self.worker_of(attempt);
        if let Err(e) = self.remove(name).await {
            let doubtful = match e.kind {
                BackendErrorKind::Ambiguous => {
                    let nodes = self.backend.doubtful(name);
                    if nodes.is_empty() {
                        worker.into_iter().collect()
                    } else {
                        nodes
                    }
                }
                _ => Vec::new(),
            };
            return Err((backend_error(e), doubtful));
        }
        self.clean_after(name, attempt, worker.as_deref()).await;
        let report = self
            .readers
            .get()
            .and_then(|db| store::report(&db, &attempt.to_string()))
            .map_err(|e| (e, Vec::new()))?;
        if let Some(report) = report {
            outcome.command_exit_code = report.command_exit_code;
            if report.oom_killed {
                outcome.oom = OomEvidence::Proven;
            }
        }
        Ok(outcome)
    }

    async fn carry_out(&self, stops: Vec<Stop>) -> Result<(), DevqError> {
        if stops.is_empty() {
            return Ok(());
        }
        let mut outputs = Vec::with_capacity(stops.len());
        for stop in &stops {
            outputs.push(match self.fetch_output(stop.job.attempt.id, &stop.name).await {
                Ok(kept) => kept,
                Err(e) => {
                    tracing::warn!(service = %stop.name, error = %e, "stopping without its output");
                    None
                }
            });
        }
        {
            let mut db = lock(&self.db);
            let mut tx = db.transaction().map_err(internal)?;
            for (stop, kept) in stops.iter().zip(&outputs) {
                let id = stop.job.attempt.id.to_string();
                store::keep_intent(&tx, &id, &stop.intent)?;
                if let Some((worker, until)) = &stop.cool {
                    store::set_cooling(&tx, worker, *until)?;
                }
                if let Some(kept) = kept {
                    let output = tx.savepoint().map_err(internal)?;
                    match self.store_output(&output, &id, kept) {
                        Ok(()) => output.commit().map_err(internal)?,
                        Err(e) => {
                            tracing::warn!(service = %stop.name, error = %e, "stopping without its output")
                        }
                    }
                }
            }
            let committing = std::time::Instant::now();
            tx.commit().map_err(internal)?;
            self.note_write(committing, true);
        }
        for (worker, until) in stops.iter().filter_map(|s| s.cool.as_ref()) {
            lock(&self.cooling).insert(worker.clone(), *until);
        }
        for stop in stops {
            let key = stop.job.id.to_string();
            let attempt = stop.job.attempt.id;
            let e = match self.removed(&stop.name, attempt, stop.outcome.clone()).await {
                Ok(outcome) => {
                    lock(&self.observed).stopped.push((stop, outcome));
                    self.settled(&key);
                    continue;
                }
                Err((e, doubtful)) => {
                    if !doubtful.is_empty() {
                        lock(&self.observed).doubtful.push((attempt, doubtful));
                    }
                    e
                }
            };
            if stop.state == JobState::Cancelled {
                let asked = store::entered_ms(
                    &*self.readers.get()?,
                    &attempt.to_string(),
                    JobState::CancelRequested,
                )?;
                let limit = self.config().limits.cancel_confirm_seconds.saturating_mul(1000);
                if asked.is_some_and(|at| self.clock.now_ms().saturating_sub(at) >= limit) {
                    tracing::warn!(job = %stop.job.id, error = %e, "settling a cancel whose stop never confirmed");
                    lock(&self.observed).unconfirmed.push((stop.job, stop.name));
                    self.settled(&key);
                    continue;
                }
                if e.message.contains("not confirmed") {
                    lock(&self.observed).reasons.push((attempt, e.message.clone()));
                }
            }
            let pending = self.removal_pending(&stop.name);
            if self.news(&key, &format!("{pending} {}", e.message)) {
                if pending {
                    tracing::debug!(job = %stop.job.id, error = %e, "the job's service is still being removed");
                } else {
                    tracing::warn!(job = %stop.job.id, error = %e, "could not follow the job");
                }
            }
        }
        Ok(())
    }

    async fn signed_report(
        &self,
        name: &str,
        attempt: AttemptId,
    ) -> Result<Option<FinalReport>, BackendError> {
        let token = self.job_token(attempt);
        let stdout: String = self
            .backend
            .last_lines(name, 64)
            .await?
            .iter()
            .filter(|c| c.stream == LogStream::Stdout)
            .map(|c| c.data.as_str())
            .collect();
        Ok(stdout
            .lines()
            .rev()
            .find_map(|line| verify_report_line(&token, line)))
    }

    async fn keep_output(&self, attempt: AttemptId, name: &str) -> Result<(), DevqError> {
        let Some(kept) = self.fetch_output(attempt, name).await? else {
            return Ok(());
        };
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        self.store_output(&tx, &attempt.to_string(), &kept)?;
        tx.commit().map_err(internal)
    }

    async fn fetch_output(&self, attempt: AttemptId, name: &str) -> Result<Option<KeptOutput>, DevqError> {
        let id = attempt.to_string();
        let (last, wanted) = {
            let db = self.readers.get()?;
            (
                store::last_log(&db, &id)?,
                store::report(&db, &id)?.map_or(0, |r| r.last_log_seq),
            )
        };
        if last > 0 && last >= wanted {
            return Ok(None);
        }
        let (mut chunks, truncated) = self.output(name).await.map_err(backend_error)?;
        chunks.retain(|c| {
            let signed = c.data.strip_prefix(REPORT_LINE_PREFIX).map(str::as_bytes);
            !signed.is_some_and(|b| {
                b.len() > 64 && b[..64].iter().all(u8::is_ascii_hexdigit) && b[64] == b' '
            })
        });
        let engine: String = chunks
            .iter()
            .map(|c| c.data.as_str())
            .filter(|data| !data.starts_with("devq-runner:"))
            .collect();
        let (seen_last, stored_chunks) = {
            let db = self.readers.get()?;
            let seen_last = store::last_log(&db, &id)?;
            let stored = if seen_last == 0 {
                Vec::new()
            } else {
                store::logs(&db, self.config().server.blob_dir(), &id, 0, usize::MAX)?.0
            };
            (seen_last, stored)
        };
        let stored: String = stored_chunks.iter().map(|c| c.data.as_str()).collect();
        Ok(Some(KeptOutput { chunks, truncated, engine, seen_last, stored }))
    }

    fn store_output(&self, tx: &Connection, id: &str, kept: &KeptOutput) -> Result<(), DevqError> {
        let KeptOutput { chunks, truncated, engine, seen_last, stored } = kept;
        let (truncated, seen_last) = (*truncated, *seen_last);
        let limit = parse_bytes(&self.config().limits.max_log_per_job).unwrap_or(0);
        let last = store::last_log(tx, id)?;
        if last == 0 {
            for chunk in chunks {
                store::add_log(tx, self.config().server.blob_dir(), id, chunk)?;
            }
            let settled = store::report(tx, id)?.map(|report| {
                report.logs_truncated || truncated || (report.last_log_seq > 0 && chunks.is_empty())
            });
            tx.execute(
                "UPDATE attempts SET logs_truncated = CASE WHEN ?3 THEN ?2 ELSE logs_truncated OR ?2 END WHERE id = ?1",
                params![id, settled.unwrap_or(truncated), settled.is_some()],
            )
            .map_err(internal)?;
        } else if last == seen_last {
            if let Some(rest) = engine
                .strip_prefix(stored.as_str())
                .filter(|r| !r.is_empty())
            {
                let (mut seq, mut used, mut cut) = (last, stored.len() as u64, false);
                for line in rest.split_inclusive('\n') {
                    if used + line.len() as u64 > limit {
                        cut = true;
                        break;
                    }
                    seq += 1;
                    used += line.len() as u64;
                    let chunk = LogChunk {
                        seq,
                        stream: LogStream::Stdout,
                        data: line.to_string(),
                        at_ms: self.clock.now_ms(),
                    };
                    store::add_log(tx, self.config().server.blob_dir(), id, &chunk)?;
                }
                let reported_cut = store::report(tx, id)?.is_some_and(|r| r.logs_truncated);
                tx.execute(
                    "UPDATE attempts SET log_bytes = ?2, logs_truncated = ?3 WHERE id = ?1",
                    params![id, int(used), reported_cut || cut || truncated],
                )
                .map_err(internal)?;
            }
        }
        Ok(())
    }

    async fn remove(&self, name: &str) -> Result<(), BackendError> {
        let now = self.clock.now_ms();
        let held = lock(&self.holding)
            .get(name)
            .filter(|h| now < h.next_ms)
            .map(|h| h.error.clone());
        if let Some(error) = held {
            return Err(error);
        }
        match self.backend.remove(name).await {
            Ok(()) => {
                lock(&self.holding).remove(name);
                lock(&self.unremoved).remove(name);
                Ok(())
            }
            Err(e) if e.kind == BackendErrorKind::Ambiguous => {
                lock(&self.unremoved).entry(name.to_string()).or_insert(now);
                let mut holding = lock(&self.holding);
                let step_ms = holding
                    .get(name)
                    .map_or(1_000, |h| h.step_ms.saturating_mul(2).min(60_000));
                holding.insert(
                    name.to_string(),
                    Hold {
                        next_ms: now.saturating_add(step_ms),
                        step_ms,
                        error: e.clone(),
                    },
                );
                Err(e)
            }
            Err(e) => {
                if e.kind == BackendErrorKind::NotOwned {
                    lock(&self.unremoved).remove(name);
                } else {
                    lock(&self.unremoved).entry(name.to_string()).or_insert(now);
                }
                Err(e)
            }
        }
    }

    fn removal_stuck(&self, name: &str) -> bool {
        let now = self.clock.now_ms();
        lock(&self.unremoved)
            .get(name)
            .is_some_and(|since| removal::is_stuck(*since, now))
    }

    fn removal_pending(&self, name: &str) -> bool {
        let failing = lock(&self.unremoved).contains_key(name);
        failing && !self.removal_stuck(name)
    }

    fn stamp_leftover(
        &self,
        job: JobId,
        attempt: &str,
        name: &str,
        worker: &str,
    ) -> Result<(), DevqError> {
        let worker = lock(&self.seen_workers)
            .iter()
            .find(|w| w.id == worker)
            .map_or_else(|| worker.to_string(), |w| w.hostname.clone());
        let reason = format!("{} {worker} for a leftover container of {name}", removal::STAMP);
        if store::note_leftover(&lock(&self.db), attempt, &reason)? {
            self.touch(job);
        }
        Ok(())
    }

    fn settle_cancel(
        &self,
        db: &Connection,
        job: &JobStatus,
        name: &str,
    ) -> Result<(), DevqError> {
        let attempt = job.attempt.id;
        let ran = job.attempt.started_at_ms.is_some();
        let check = job
            .attempt
            .worker_id
            .as_deref()
            .map(|worker| format!("; check worker {worker} for a leftover container of {name}"))
            .unwrap_or_default();
        let (state, outcome, reason) = if ran {
            let message = format!("the stop was not confirmed and the command had started{check}");
            (
                JobState::OutcomeUnknown,
                ended(OutcomeKind::Unknown, Some(ErrorCode::OutcomeUnknown), &message),
                message,
            )
        } else {
            let message =
                format!("cancelled; the stop was not confirmed and the command never started{check}");
            (
                JobState::Cancelled,
                ended(OutcomeKind::Cancelled, None, &message),
                message,
            )
        };
        let change = Change {
            reason: Some(&reason),
            outcome: Some(outcome),
            ..Change::default()
        };
        self.advance(db, attempt, state, change)?;
        db.execute(
            "UPDATE attempts SET gone = 1 WHERE id = ?1",
            [attempt.to_string()],
        )
        .map_err(internal)?;
        Ok(())
    }

    async fn follow(
        &self,
        record: &Record,
        workers: &[WorkerInfo],
        seen: Option<ServiceObservation>,
        stops: &mut Vec<Stop>,
    ) -> Result<(), DevqError> {
        let job = &record.job;
        let attempt = job.attempt.id;
        let name = service_name(&self.config().pool.name, job.id, job.attempt.number);
        let stop = |intent: &str, state: JobState, reason: &str, code: Option<ErrorCode>| {
            let kind = match state {
                JobState::Cancelled => OutcomeKind::Cancelled,
                JobState::TimedOut => OutcomeKind::TimedOut,
                JobState::Unschedulable => OutcomeKind::Unschedulable,
                _ => OutcomeKind::InfrastructureFailed,
            };
            Stop {
                job: job.clone(),
                name: name.clone(),
                intent: intent.to_string(),
                state,
                reason: reason.to_string(),
                outcome: ended(kind, code, reason),
                cool: None,
            }
        };
        let requeue = |cooling: bool| {
            let worker = job.attempt.worker_id.clone().filter(|_| cooling);
            let until = self.clock.now_ms().saturating_add(
                self.config().limits.start_timeout_seconds.saturating_mul(1000),
            );
            Stop {
                cool: worker.map(|w| (w, until)),
                ..stop(
                    "requeue",
                    JobState::TimedOut,
                    "did not start within its start timeout",
                    Some(ErrorCode::QueueTimeout),
                )
            }
        };
        let expire = || {
            stop(
                "expire",
                JobState::TimedOut,
                "did not start within its queue timeout",
                Some(ErrorCode::QueueTimeout),
            )
        };
        let deadline = || {
            stop(
                "stop:timed_out",
                JobState::TimedOut,
                "ran longer than its execution timeout",
                Some(ErrorCode::ExecutionTimeout),
            )
        };
        let unschedulable = |message: &str| {
            stop("stop:unschedulable", JobState::Unschedulable, message, Some(ErrorCode::Unschedulable))
        };
        let refused = |message: &str| {
            stop(
                "stop:infrastructure_failed",
                JobState::InfrastructureFailed,
                message,
                Some(ErrorCode::BackendError),
            )
        };
        if let Some(seen) = &seen {
            if seen.labels.get(LABEL_ATTEMPT) != Some(&attempt.to_string()) {
                let message = format!("service {name} is not this attempt's; it was left alone");
                let outcome = ended(
                    OutcomeKind::InfrastructureFailed,
                    Some(ErrorCode::BackendError),
                    &message,
                );
                return self.finish(attempt, JobState::InfrastructureFailed, &message, outcome);
            }
            if !record.confirmed {
                lock(&self.observed).confirmed.push(attempt);
            }
        }
        let state = store::job(&*self.readers.get()?, job.id)?.map_or(job.state, |r| r.job.state);
        let report = store::report(&*self.readers.get()?, &attempt.to_string())?;
        let finished = seen
            .as_ref()
            .is_some_and(|s| matches!(s.task, TaskState::Complete | TaskState::Failed));
        let command_ended = report
            .as_ref()
            .is_some_and(|r| matches!(r.termination, Termination::Exited | Termination::Signalled));
        let lost = seen.as_ref().is_none_or(|s| {
            matches!(
                s.task,
                TaskState::Shutdown | TaskState::Orphaned | TaskState::Unknown
            )
        });
        if lost && report.is_some() && state != JobState::Queued {
            return self.collect(job, &name, None).await;
        }

        if state == JobState::CancelRequested && !finished && !command_ended {
            stops.push(stop("stop:cancelled", JobState::Cancelled, "cancelled on request", None));
            return Ok(());
        }

        let intent = store::intent(&*self.readers.get()?, &attempt.to_string())?;
        let (intent, doubtful) = match intent.as_deref().map(|i| i.split_once('|')) {
            Some(Some((base, nodes))) => (Some(base), nodes.strip_prefix("doubtful:")),
            Some(None) => (intent.as_deref(), None),
            None => (None, None),
        };
        let unanswered = doubtful.into_iter().flat_map(|nodes| nodes.split(',')).any(|node| {
            workers
                .iter()
                .find(|w| w.id == node)
                .is_none_or(|w| matches!(w.availability, Availability::Down | Availability::Unknown))
        });
        if !finished && unanswered {
            return Ok(());
        }
        if !finished {
            let resumed = match intent {
                Some("requeue") => Some(requeue(false)),
                Some("expire") => Some(expire()),
                Some("stop:timed_out") if state != JobState::CancelRequested => Some(deadline()),
                Some("stop:unschedulable") => Some(unschedulable(
                    &never_fits(workers, &self.expected(), &job.request)
                        .unwrap_or_else(|| "no node can ever fit this job".to_string()),
                )),
                Some("stop:infrastructure_failed") => Some(refused(
                    &seen
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .unwrap_or_else(|| "the node refused the task".to_string()),
                )),
                _ => None,
            };
            if let Some(resumed) = resumed {
                stops.push(resumed);
                return Ok(());
            }
        }

        let Some(seen) = seen else {
            return match state {
                JobState::Submitted if !record.confirmed && self.queue_expired(job) => {
                    let message = "could not be submitted within its queue timeout";
                    let outcome = ended(
                        OutcomeKind::TimedOut,
                        Some(ErrorCode::QueueTimeout),
                        message,
                    );
                    self.finish(attempt, JobState::TimedOut, message, outcome)
                }
                JobState::Submitted if !record.confirmed => {
                    self.create(job, job.attempt.worker_id.as_deref()).await
                }
                JobState::OutcomeUnknown => {
                    lock(&self.observed).gone.push(attempt);
                    Ok(())
                }
                _ => {
                    lock(&self.observed).moves.push(Move {
                        attempt,
                        next: JobState::OutcomeUnknown,
                        reason: Some("the service disappeared".to_string()),
                        worker: None,
                    });
                    Ok(())
                }
            };
        };

        if state == JobState::CancelRequested && command_ended {
            return self.collect(job, &name, Some(&seen)).await;
        }

        if command_ended
            && !finished
            && matches!(state, JobState::Starting | JobState::Running | JobState::Collecting)
        {
            if state != JobState::Collecting {
                let change = Change {
                    reason: Some("the command ended; waiting for its container to stop"),
                    ..Change::default()
                };
                if self.advance(&lock(&self.db), attempt, JobState::Collecting, change)? {
                    self.touch(job.id);
                    return Ok(());
                }
            } else {
                let noticed = store::entered_ms(
                    &*self.readers.get()?,
                    &attempt.to_string(),
                    JobState::Collecting,
                )?;
                let settle = self.config().limits.report_settle_seconds.saturating_mul(1000);
                if noticed.is_some_and(|at| self.clock.now_ms().saturating_sub(at) < settle) {
                    return Ok(());
                }
                return self.collect(job, &name, Some(&seen)).await;
            }
        }

        if !finished {
            let started = job.attempt.started_at_ms;
            let grace = self.runner_grace_seconds();
            let ran_out = started.is_some_and(|at| {
                self.clock.now_ms().saturating_sub(at)
                    >= job
                        .request
                        .execution_timeout_seconds
                        .saturating_add(grace)
                        .saturating_mul(1000)
            });
            if ran_out {
                let reported = store::report(&*self.readers.get()?, &attempt.to_string())?.is_some();
                let line = if reported || self.config().server.worker_url.is_none() {
                    None
                } else {
                    self.signed_report(&name, attempt).await.ok().flatten()
                };
                if reported || line.is_some_and(|r| self.runner_report(job, &r).is_ok()) {
                    return self.collect(job, &name, Some(&seen)).await;
                }
                stops.push(deadline());
                return Ok(());
            }
            if started.is_none()
                && !matches!(seen.task, TaskState::Running)
                && self.queue_expired(job)
            {
                stops.push(expire());
                return Ok(());
            }
            if state == JobState::Starting
                && report.is_none()
                && seen.task.job_state() == JobState::Starting
            {
                let since = store::entered_ms(
                    &*self.readers.get()?,
                    &attempt.to_string(),
                    JobState::Starting,
                )?;
                let limit = self.config().limits.start_timeout_seconds.saturating_mul(1000);
                if since.is_some_and(|at| self.clock.now_ms().saturating_sub(at) >= limit) {
                    stops.push(requeue(true));
                    return Ok(());
                }
            }
            if matches!(seen.task, TaskState::Pending(_)) {
                if let Some(message) = never_fits(workers, &self.expected(), &job.request) {
                    stops.push(unschedulable(&message));
                    return Ok(());
                }
            }
        }

        fn why(seen: &ServiceObservation) -> Option<String> {
            seen.message.clone().or_else(|| {
                let words = match seen.task {
                    TaskState::Pending(PendingReason::InsufficientResources) => {
                        "waiting for another job to free capacity"
                    }
                    TaskState::Pending(PendingReason::NoSuitableNode) => {
                        "no eligible node right now"
                    }
                    TaskState::Pending(PendingReason::ImagePull) => "preparing: pulling the image",
                    TaskState::Pending(PendingReason::Other) => {
                        "starting: waiting for the node to accept the task"
                    }
                    TaskState::Starting => "starting: the node is preparing the container",
                    TaskState::Rejected => "the node refused the task",
                    TaskState::Shutdown => "the task was shut down from outside devq",
                    TaskState::Orphaned => "the worker holding the task stopped answering",
                    TaskState::Unknown => "the service has no visible task",
                    _ => return None,
                };
                Some(words.to_string())
            })
        }
        let reason = why(&seen).or_else(|| {
            (!seen.gpus.is_empty()).then(|| format!("running with GPU {}", seen.gpus.join(", ")))
        });
        let change = Change {
            reason: reason.as_deref(),
            worker: seen.worker_id.as_deref(),
            outcome: None,
        };
        match seen.task.job_state() {
            JobState::Collecting => self.collect(job, &name, Some(&seen)).await,
            JobState::InfrastructureFailed => {
                stops.push(refused(reason.as_deref().unwrap_or_default()));
                Ok(())
            }
            next => {
                lock(&self.observed).moves.push(Move {
                    attempt,
                    next,
                    reason: change.reason.map(str::to_string),
                    worker: change.worker.map(str::to_string),
                });
                Ok(())
            }
        }
    }

    /// Keeps the output, journals the result and only then removes the service. `seen` is `None`
    /// when the engine can no longer say how the task ended and only the runner's report can.
    async fn collect(
        &self,
        job: &JobStatus,
        name: &str,
        seen: Option<&ServiceObservation>,
    ) -> Result<(), DevqError> {
        let attempt = job.attempt.id;
        let id = attempt.to_string();
        let cancel_asked = {
            let db = lock(&self.db);
            let asked =
                store::job(&db, job.id)?.is_some_and(|r| r.job.state == JobState::CancelRequested);
            let change = Change {
                worker: seen.and_then(|s| s.worker_id.as_deref()),
                ..Change::default()
            };
            self.advance(&db, attempt, JobState::Collecting, change)?;
            asked
        };
        if self.config().server.worker_url.is_some() && store::report(&*self.readers.get()?, &id)?.is_none()
        {
            match self.signed_report(name, attempt).await {
                Ok(Some(report)) => {
                    if let Err(e) = self.runner_report(job, &report) {
                        tracing::warn!(service = %name, error = %e, "ignoring a report line the journal refused");
                    }
                }
                Ok(None) => {}
                Err(e) if seen.is_some() => return Err(backend_error(e)),
                Err(_) => {}
            }
        }
        let kept = self.keep_output(attempt, name).await;
        if seen.is_some() {
            kept?;
        }
        let unknown;
        {
            let mut db = lock(&self.db);
            let tx = db.transaction().map_err(internal)?;
            let (mut state, outcome) = match &self.config().server.worker_url {
                Some(_) => self.reported(&tx, job, seen)?,
                None => engine_result(job, seen),
            };
            // Only somebody who asked for a stop gets `cancelled`.
            if state == JobState::Cancelled {
                if cancel_asked {
                    self.advance(&tx, attempt, JobState::CancelRequested, Change::default())?;
                } else {
                    state = JobState::InfrastructureFailed;
                }
            }
            let change = Change {
                outcome: Some(outcome),
                ..Change::default()
            };
            unknown = state == JobState::OutcomeUnknown;
            self.advance(&tx, attempt, state, change)?;
            tx.commit().map_err(internal)?;
        }
        if !unknown {
            self.drop_unlisted_blobs(&id)?;
        }
        self.touch(job.id);
        let worker = seen.and_then(|s| s.worker_id.clone()).or_else(|| job.attempt.worker_id.clone());
        if let Err(e) = self.remove(name).await {
            if let Some(worker) = &worker {
                if self.removal_stuck(name) {
                    self.stamp_leftover(job.id, &id, name, worker)?;
                }
            }
            return Err(backend_error(e));
        }
        self.clean_after(name, attempt, worker.as_deref()).await;
        Ok(())
    }

    fn journalled(&self, seen: &ServiceObservation) -> Result<bool, DevqError> {
        self.readers.get()?
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM attempts WHERE id = ?1 AND job_id = ?2)",
                params![seen.labels.get(LABEL_ATTEMPT), seen.labels.get(LABEL_JOB)],
                |r| r.get(0),
            )
            .map_err(internal)
    }

    /// Removes this pool's services that nothing waits for any more: their attempt ended, or was
    /// replaced by a retry somebody asked for. Services the journal does not know are left alone.
    async fn sweep(&self, owned: Vec<ServiceObservation>) -> Result<(), DevqError> {
        let unlisted: Vec<String> = lock(&self.unremoved)
            .keys()
            .filter(|name| !owned.iter().any(|seen| seen.name == **name))
            .cloned()
            .collect();
        for name in unlisted {
            let behind = self.attempt_behind(&name)?;
            if behind.as_ref().is_none_or(|(_, state, _)| state.is_terminal()) {
                self.tidy(&name, behind.map(|(job, _, attempt)| (job, attempt)))
                    .await?;
            }
        }
        for seen in owned {
            let (Some(job), Some(attempt)) =
                (seen.labels.get(LABEL_JOB), seen.labels.get(LABEL_ATTEMPT))
            else {
                continue;
            };
            let Ok(job) = job.parse::<JobId>() else {
                continue;
            };
            let record = store::job(&*self.readers.get()?, job)?;
            let Some(record) = record.filter(|_| self.journalled(&seen).unwrap_or(false)) else {
                tracing::warn!(service = %seen.name, "a service this journal does not know; left alone");
                continue;
            };
            let current = record.job.attempt.id.to_string() == *attempt;
            if !current || record.job.state.is_terminal() {
                // One that will not go is tried again next pass; it must not hold up the queue.
                self.tidy(&seen.name, Some((job, attempt.clone()))).await?;
            }
        }
        Ok(())
    }

    fn attempt_behind(&self, service: &str) -> Result<Option<(JobId, JobState, String)>, DevqError> {
        let prefix = format!("devq-{}-", self.config().pool.name);
        let Some((job, number)) = service
            .strip_prefix(&prefix)
            .and_then(|rest| rest.rsplit_once("-a"))
            .and_then(|(job, number)| Some((job.parse::<JobId>().ok()?, number.parse::<u32>().ok()?)))
        else {
            return Ok(None);
        };
        let found: Option<(String, String)> = self
            .readers
            .get()?
            .query_row(
                "SELECT state, id FROM attempts WHERE job_id = ?1 AND number = ?2",
                params![job.to_string(), number],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((state, attempt)) = found else {
            return Ok(None);
        };
        Ok(Some((job, state.parse()?, attempt)))
    }

    async fn tidy(&self, name: &str, attempt: Option<(JobId, String)>) -> Result<(), DevqError> {
        match self.remove(name).await {
            Ok(()) => {
                self.settled(name);
                if let Some((job, attempt)) = attempt {
                    if store::clear_leftover(&lock(&self.db), &attempt)? {
                        self.touch(job);
                    }
                }
            }
            Err(e) => {
                let pending = self.removal_pending(name);
                if let Some((job, attempt)) = attempt.filter(|_| self.removal_stuck(name)) {
                    if let Some(worker) = attempt.parse().ok().and_then(|id| self.worker_of(id)) {
                        self.stamp_leftover(job, &attempt, name, &worker)?;
                    }
                }
                if self.news(name, &format!("{pending} {}", e.message)) {
                    if pending {
                        tracing::debug!(service = %name, error = %e, "a finished service is still being removed");
                    } else {
                        tracing::warn!(service = %name, error = %e, "could not remove a finished service");
                    }
                }
            }
        }
        Ok(())
    }

    async fn dispatch(&self, workers: &[WorkerInfo]) -> Result<(), DevqError> {
        struct Node {
            id: String,
            name: String,
            labels: Vec<String>,
            exclusive: Vec<String>,
            gpus: u32,
            gpus_free: u32,
            gpu_fault: Option<String>,
            platform: Platform,
            total: ResourceRequest,
            free: ResourceRequest,
            held: Vec<(ResourceRequest, u64)>,
            disk_free: Option<u64>,
            load: Option<NodeLoad>,
            barrier: Option<(u64, ResourceRequest)>,
            disk_key: String,
            disk_slots: Option<u32>,
            disk_group: Option<String>,
            awaiting_reading: bool,
            jobs: u32,
            running: Vec<(ResourceRequest, u64)>,
            mem_available: Option<u64>,
            gaps: u64,
        }
        const DISK_SETTLE_MS: u64 = 10_000;
        const HEADROOM_HOLD_MS: u64 = 600_000;
        let plus = |a: ResourceRequest, b: ResourceRequest| ResourceRequest {
            nano_cpus: a.nano_cpus.saturating_add(b.nano_cpus),
            memory_bytes: a.memory_bytes.saturating_add(b.memory_bytes),
        };
        let minus = |a: ResourceRequest, b: ResourceRequest| ResourceRequest {
            nano_cpus: a.nano_cpus.saturating_sub(b.nano_cpus),
            memory_bytes: a.memory_bytes.saturating_sub(b.memory_bytes),
        };
        let (mut queued, placed) = {
            let db = self.readers.get()?;
            let outstanding: Vec<JobState> = JobState::ALL
                .into_iter()
                .filter(|s| s.is_outstanding())
                .collect();
            (
                store::in_states(&db, &[JobState::Queued])?,
                store::in_states(&db, &outstanding)?,
            )
        };
        if queued.is_empty() {
            return Ok(());
        }
        if let Some(why) = self.degraded() {
            tracing::debug!("{why}");
            return Ok(());
        }
        queued.retain(|r| !self.queue_expired(&r.job));
        let destroying = store::destroying_keys(&*self.readers.get()?)?;
        queued.retain(|r| {
            r.job.request.cache_key.as_ref().is_none_or(|key| {
                !destroying.iter().any(|(principal, platform, k, _)| {
                    *principal == r.job.principal
                        && r.job.request.arches().iter().any(|a| platform == a.as_str())
                        && k == key
                })
            })
        });
        self.release_backed_off(&mut queued)?;
        if queued.is_empty() {
            return Ok(());
        }
        queued.sort_by_key(|r| std::cmp::Reverse(r.job.request.priority));
        let now = self.clock.now_ms();
        let grace = self.runner_grace_seconds();
        let ends = |job: &JobStatus| {
            let limit = job.request.execution_timeout_seconds.saturating_add(grace);
            job.attempt
                .started_at_ms
                .unwrap_or(now)
                .saturating_add(limit.saturating_mul(1000))
        };
        let history = self.finish.history(&*self.readers.get()?, now)?;
        let held_back: Vec<String> = workers
            .iter()
            .filter(|w| w.eligible)
            .filter_map(|w| {
                self.pressure_held(w.load.as_ref(), w.hardware.as_ref().and_then(Hardware::threads)).map(|why| match why.strip_prefix("waits for disk") {
                    Some(rest) => format!("waits for disk on {}{rest}", w.hostname),
                    None => format!("{} {why}", w.hostname),
                })
            })
            .collect();
        let mut heavy_used = self.heavy_in_use(&placed, workers);
        let mut nodes: Vec<Node> = workers
            .iter()
            .filter(|w| {
                w.eligible
                    && w.availability == Availability::Ready
                    && self
                        .pressure_held(w.load.as_ref(), w.hardware.as_ref().and_then(Hardware::threads))
                        .is_none()
            })
            .filter(|w| {
                lock(&self.cooling)
                    .get(&w.id)
                    .is_none_or(|until| *until <= now)
            })
            .map(|w| {
                let here: Vec<&JobStatus> = placed
                    .iter()
                    .map(|r| &r.job)
                    .filter(|job| job.attempt.worker_id.as_deref() == Some(w.id.as_str()))
                    .collect();
                let held: Vec<(ResourceRequest, u64)> = here
                    .iter()
                    .map(|job| (job.request.reservation(), ends(job)))
                    .collect();
                let journalled = held
                    .iter()
                    .fold(ResourceRequest::default(), |sum, (r, _)| plus(sum, *r));
                let seen_by_swarm = here
                    .iter()
                    .filter(|job| matches!(job.state, JobState::Starting | JobState::Running))
                    .fold(ResourceRequest::default(), |sum, job| {
                        plus(sum, job.request.reservation())
                    });
                let outside = minus(w.reserved.unwrap_or_default(), seen_by_swarm);
                let (disk_key, disk_slots, disk_group) = self.disk_seat(w);
                let awaiting_reading = w.load.is_some()
                    && lock(&self.disk_placed).get(&w.id).is_some_and(|placed_at| {
                        lock(&self.loads)
                            .get(&w.id)
                            .is_some_and(|(_, at)| *at <= placed_at.saturating_add(DISK_SETTLE_MS))
                    });
                let running: Vec<(ResourceRequest, u64)> = here
                    .iter()
                    .map(|job| {
                        let end = history.expected_end(
                            &job.request.route_class(),
                            w.platform.arch,
                            job.attempt.started_at_ms,
                            now,
                            ends(job),
                        );
                        (job.request.reservation(), end)
                    })
                    .collect();
                Node {
                    jobs: here.len() as u32,
                    mem_available: self.memory_available(&w.id),
                    gaps: here.iter().map(|job| busfactory_devq_core::headroom::gap(&job.request)).sum(),
                    disk_key,
                    disk_slots,
                    disk_group,
                    awaiting_reading,
                    id: w.id.clone(),
                    name: w.hostname.clone(),
                    labels: w.labels.clone(),
                    exclusive: w.exclusive.clone(),
                    gpus: w.gpus.total,
                    gpus_free: if w.gpus.unhealthy.is_some() {
                        0
                    } else {
                        w.gpus.total.saturating_sub(
                            here.iter().map(|job| job.request.gpus).sum::<u32>(),
                        )
                    },
                    gpu_fault: w.gpus.unhealthy.clone(),
                    platform: w.platform,
                    total: w.total,
                    free: minus(minus(w.total, journalled), outside),
                    held,
                    running,
                    disk_free: w
                        .disk
                        .and_then(|d| d.budget.map(|b| b.saturating_sub(d.reserved))),
                    load: w.load,
                    barrier: None,
                }
            })
            .collect();
        let ceiling = self.config().pool.max_outstanding_services as usize;
        let unreported_max_jobs = self.config().pool.unreported_max_jobs;
        let unreported_wait =
            |n: &Node| unreported_wait_words(&n.name, n.load.is_none(), n.jobs, unreported_max_jobs);
        let mut outstanding = placed.len();
        let mut waiting = 0;
        let keys_of = |job: &JobStatus| -> Vec<(String, &'static str, String)> {
            job.request
                .cache_key
                .iter()
                .flat_map(|key| {
                    job.request
                        .arches()
                        .into_iter()
                        .map(|arch| (job.principal.clone(), arch.as_str(), key.clone()))
                })
                .collect()
        };
        let mut key_holder: HashMap<_, JobId> = placed
            .iter()
            .flat_map(|r| keys_of(&r.job).into_iter().map(|key| (key, r.job.id)))
            .collect();
        let mut waits: Vec<(AttemptId, String)> = Vec::new();
        let mut places: Vec<(JobStatus, String)> = Vec::new();
        let mut shadowed: HashMap<JobId, Option<serde_json::Value>> = HashMap::new();
        let mut stays: Vec<(JobId, serde_json::Value)> = Vec::new();
        let mut shown: HashMap<JobId, Vec<(String, FinishTerms)>> = HashMap::new();
        let mut stay_claims: HashSet<usize> = HashSet::new();
        let router = self.config().pool.router;
        let queued_ids: HashSet<JobId> = queued.iter().map(|r| r.job.id).collect();
        let mut tally = arch_share::Tally::read(
            &*self.readers.get()?,
            &self.config().pool.arch_share,
            now.saturating_sub(arch_share::WINDOW_MS),
        )?;
        let mut made_whole: Vec<JobId> = Vec::new();
        for Record { mut job, .. } in queued {
            let (not_before, avoid): (Option<i64>, Option<String>) = self.readers.get()?
                .query_row(
                    "SELECT not_before_ms, avoid_worker FROM attempts WHERE id = ?1",
                    [job.attempt.id.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(internal)?;
            if not_before.is_some_and(|until| until > int(now)) {
                for key in keys_of(&job) {
                    key_holder.entry(key).or_insert(job.id);
                }
                continue;
            }
            if let Some(message) = never_fits(workers, &self.expected(), &job.request) {
                let outcome = ended(
                    OutcomeKind::Unschedulable,
                    Some(ErrorCode::Unschedulable),
                    &message,
                );
                self.finish(job.attempt.id, JobState::Unschedulable, &message, outcome)?;
                continue;
            }
            if let Some((holder, key)) = keys_of(&job)
                .into_iter()
                .find_map(|key| key_holder.get(&key).map(|holder| (*holder, key.2)))
            {
                let reason = format!(
                    "waits for job {holder} on cache key {key}; submit without the key to run now"
                );
                if steady_reason(job.reason.as_deref().unwrap_or_default()) != steady_reason(&reason) {
                    waits.push((job.attempt.id, reason));
                }
                continue;
            }
            let want = job.request.reservation();
            let arches = job.request.arches();
            let requires = &job.request.requires;
            let gpus = job.request.gpus;
            let carries = |n: &Node| {
                requires.iter().all(|r| n.labels.contains(r))
                    && n.exclusive.iter().all(|e| requires.contains(e))
            };
            let ends_at = ends(&job);
            let disk = job.request.disk_bytes;
            let disk_short = |n: &Node| disk.zip(n.disk_free).filter(|(d, free)| d > free);
            let heavy = self.is_heavy(&job);
            let disk_wait = |n: &Node| -> Option<String> {
                if !heavy {
                    return None;
                }
                let used = heavy_used.get(&n.disk_key).copied().unwrap_or(0);
                match n.disk_slots {
                    Some(slots) if used >= slots => Some(disk_wait_words(
                        &n.name,
                        used,
                        slots,
                        n.disk_group.as_deref(),
                        n.load.map(|l| l.io_pct),
                    )),
                    _ if n.awaiting_reading => Some(format!(
                        "waits for disk on {} (no load reading since its last heavy job started)",
                        n.name
                    )),
                    _ => None,
                }
            };
            let gap = busfactory_devq_core::headroom::gap(&job.request);
            let whole = job.request.resources;
            let held_too_long =
                gap > 0 && now.saturating_sub(job.created_at_ms) >= HEADROOM_HOLD_MS;
            let overcommit_wait = |n: &Node, gap: u64| -> Option<String> {
                if gap == 0 {
                    return None;
                }
                busfactory_devq_core::headroom::wait(&n.name, self.node_backoff_until(&n.id), n.mem_available, n.gaps, gap)
            };
            let mut holders = Vec::new();
            for (principal, arch, key) in keys_of(&job) {
                holders.extend(store::cache_holder(
                    &*self.readers.get()?,
                    &principal,
                    arch,
                    &key,
                )?);
            }
            holders.retain(|holder| avoid.as_deref() != Some(holder.as_str()));
            let holder = holders
                .iter()
                .find(|h| nodes.iter().any(|n| n.id == **h))
                .or(holders.first())
                .cloned();
            let preferred = tally
                .preferred(&self.config().pool.arch_share)
                .filter(|_| !job.request.alternatives.is_empty());
            let pick = |want: ResourceRequest, gap: u64| nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| outstanding < ceiling && arches.contains(&n.platform.arch))
                .filter(|(_, n)| carries(n) && gpus <= n.gpus_free)
                .filter(|(_, n)| want.fits(&n.free))
                .filter(|(_, n)| disk_short(n).is_none())
                .filter(|(_, n)| disk_wait(n).is_none())
                .filter(|(_, n)| unreported_wait(n).is_none())
                .filter(|(_, n)| overcommit_wait(n, gap).is_none())
                .filter(|(_, n)| {
                    n.barrier
                        .is_none_or(|(shadow, spare)| ends_at <= shadow || want.fits(&spare))
                })
                .min_by_key(|(_, n)| {
                    (
                        avoid.as_deref() == Some(n.id.as_str()),
                        holder.as_deref() != Some(n.id.as_str()),
                        preferred.is_some_and(|arch| n.platform.arch != arch),
                        Reverse(
                        placement_score(&self.config().pool, n.total, minus(n.free, want), n.load)
                            .total_permille,
                        ),
                    )
                })
                .map(|(i, _)| i);
            let overcommitted = pick(want, gap);
            let at_full_limit = overcommitted.is_none() && held_too_long;
            let room_pick = if at_full_limit {
                pick(whole, 0)
            } else {
                overcommitted
            };
            let (want, gap) = if at_full_limit { (whole, 0) } else { (want, gap) };
            let class = job.request.route_class();
            let share = |free: u64, of: u64| if of == 0 { 0.0 } else { free as f64 / of as f64 };
            let candidates: Vec<finish::Candidate> = nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| outstanding < ceiling && arches.contains(&n.platform.arch))
                .filter(|(_, n)| carries(n) && gpus <= n.gpus_free)
                .filter(|(_, n)| disk_short(n).is_none() && disk_wait(n).is_none())
                .filter(|(_, n)| unreported_wait(n).is_none())
                .filter(|(_, n)| overcommit_wait(n, gap).is_none())
                .filter_map(|(index, n)| {
                    let barred = n
                        .barrier
                        .is_some_and(|(shadow, spare)| ends_at > shadow && !want.fits(&spare));
                    let wait = match n.barrier {
                        Some((shadow, _)) if barred && want.fits(&n.free) => {
                            shadow.saturating_sub(now).div_ceil(1000)
                        }
                        _ => finish::wait_seconds(now, n.free, want, &n.running)?,
                    };
                    if wait > 0 && stay_claims.contains(&index) {
                        return None;
                    }
                    let left = minus(n.free, want);
                    let fill = 1.0
                        - share(left.nano_cpus, n.total.nano_cpus)
                            .min(share(left.memory_bytes, n.total.memory_bytes));
                    let arch = n.platform.arch;
                    let cold = if job.request.cache_key.is_some() && !holders.contains(&n.id) {
                        history.cold_seconds(&class, arch)
                    } else {
                        0
                    };
                    Some(finish::Candidate {
                        index,
                        now: wait == 0 && !barred,
                        terms: finish::terms(
                            wait,
                            history.run_seconds(&class, arch),
                            cold,
                            finish::slowdown_permille(&self.config().pool, n.load, fill),
                        ),
                        avoid: avoid.as_deref() == Some(n.id.as_str()),
                        off_share: preferred.is_some_and(|a| arch != a),
                        score: placement_score(&self.config().pool, n.total, left, n.load)
                            .total_permille,
                    })
                })
                .collect();
            let decision = finish::decide(&candidates, self.config().cache.affinity_wait_seconds);
            let finish_rules = router == Router::Finish;
            let picked = if finish_rules {
                match decision {
                    finish::Decision::Place(i) => Some(i),
                    _ => None,
                }
            } else {
                room_pick
            };
            let holder_waited_for = holder
                .as_ref()
                .filter(|_| !(finish_rules && history.knows_cold(&class)))
                .filter(|holder| {
                    let young = now.saturating_sub(job.created_at_ms)
                        < self.config().cache.affinity_wait_seconds * 1000;
                    young
                        && picked.is_some_and(|i| nodes[i].id != **holder)
                        && nodes.iter().any(|n| n.id == **holder)
                });
            let chosen = picked.filter(|_| holder_waited_for.is_none());
            let name_of = |i: usize| nodes[i].name.clone();
            let other_rule = match (finish_rules, room_pick) {
                (true, Some(i)) => finish::Decision::Place(i),
                (true, None) => finish::Decision::Nothing,
                (false, _) => decision,
            };
            let router_name = router.as_str();
            let staying = finish_rules && chosen.is_none() && matches!(decision, finish::Decision::Stay { .. });
            if staying {
                if self.finish.note_stay(job.id) {
                    if let Some(detail) =
                        finish::difference(router_name, None, other_rule, &candidates, name_of)
                    {
                        stays.push((job.id, detail));
                    }
                }
            } else if chosen.is_some() && !(finish_rules && self.finish.was_staying(job.id)) {
                shadowed.insert(
                    job.id,
                    finish::difference(router_name, chosen, other_rule, &candidates, name_of),
                );
            }
            let Some(i) = chosen else {
                for key in keys_of(&job) {
                    key_holder.entry(key).or_insert(job.id);
                }
                shown.insert(
                    job.id,
                    candidates
                        .iter()
                        .map(|c| (nodes[c.index].id.clone(), c.terms))
                        .collect(),
                );
                if let (true, finish::Decision::Stay { index, .. }) = (finish_rules, decision) {
                    stay_claims.insert(index);
                    let reason = format!(
                        "waits for {}, where it should finish sooner than on the nodes with room now",
                        nodes[index].name
                    );
                    if steady_reason(job.reason.as_deref().unwrap_or_default()) != steady_reason(&reason) {
                        waits.push((job.attempt.id, reason));
                    }
                    continue;
                }
                if waiting == 0 {
                    let shadows: Vec<Option<(u64, ResourceRequest)>> = nodes
                        .iter()
                        .map(|n| {
                            if !arches.contains(&n.platform.arch)
                                || !carries(n)
                                || gpus > n.gpus
                                || !want.fits(&n.total)
                            {
                                return None;
                            }
                            let want = if held_too_long && whole.fits(&n.total) {
                                whole
                            } else {
                                want
                            };
                            let mut held = n.held.clone();
                            held.sort_by_key(|(_, end)| *end);
                            let mut free = n.free;
                            held.into_iter().find_map(|(r, end)| {
                                free = plus(free, r);
                                want.fits(&free).then(|| (end, minus(free, want)))
                            })
                        })
                        .collect();
                    let soonest = shadows
                        .iter()
                        .enumerate()
                        .filter_map(|(i, s)| s.map(|s| (i, s)))
                        .min_by_key(|(_, (end, _))| *end);
                    if let Some((i, barrier)) = soonest {
                        nodes[i].barrier = Some(barrier);
                    }
                }
                waiting += 1;
                let mut reason =
                    format!("number {waiting} in the queue, waiting for room on a worker");
                for n in nodes.iter().filter(|n| arches.contains(&n.platform.arch)) {
                    if let Some(wait) = disk_wait(n) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    if let Some(wait) = unreported_wait(n) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    if let Some(wait) = overcommit_wait(n, gap) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    let missing: Vec<&str> = requires
                        .iter()
                        .filter(|r| !n.labels.contains(r))
                        .map(String::as_str)
                        .collect();
                    if !missing.is_empty() {
                        reason.push_str(&format!("; {} lacks {}", n.name, missing.join(", ")));
                    }
                    let kept_for: Vec<&str> = n
                        .exclusive
                        .iter()
                        .filter(|e| !requires.contains(e))
                        .map(String::as_str)
                        .collect();
                    if !kept_for.is_empty() {
                        reason.push_str(&format!(
                            "; {} takes only jobs that require {}",
                            n.name,
                            kept_for.join(", ")
                        ));
                    }
                    if let (true, Some(fault)) = (gpus > 0, &n.gpu_fault) {
                        reason.push_str(&format!("; {} gpu probe failed: {fault}", n.name));
                    } else if gpus > n.gpus_free && n.gpus > 0 {
                        reason.push_str(&format!(
                            "; {} has {} of {} GPUs free",
                            n.name, n.gpus_free, n.gpus
                        ));
                    }
                }
                if let Some(holder) = holder_waited_for {
                    reason.push_str(&format!(
                        "; waits up to {}s for {holder}, which holds the cache volume of key {}",
                        self.config().cache.affinity_wait_seconds,
                        job.request.cache_key.as_deref().unwrap_or_default()
                    ));
                }
                if !held_back.is_empty() {
                    reason.push_str(&format!(" (held back: {})", held_back.join(", ")));
                }
                for (name, why) in out_nodes_holding(
                    workers,
                    &self.expected(),
                    &job.request,
                ) {
                    reason.push_str(&format!("; waits for {name} (out: {why})"));
                }
                if steady_reason(job.reason.as_deref().unwrap_or_default()) != steady_reason(&reason) {
                    waits.push((job.attempt.id, reason));
                }
                continue;
            };
            let (want, gap) = if at_full_limit { (whole, 0) } else { (want, gap) };
            if at_full_limit {
                tracing::info!(job = %job.id, "held for memory headroom too long, placed at its full limit");
                job.request.reserve_memory_bytes = None;
                made_whole.push(job.id);
            }
            let node = &mut nodes[i];
            node.free = minus(node.free, want);
            node.disk_free = node.disk_free.map(|f| f.saturating_sub(disk.unwrap_or(0)));
            node.gpus_free = node.gpus_free.saturating_sub(gpus);
            node.jobs += 1;
            node.gaps = node.gaps.saturating_add(gap);
            if heavy {
                *heavy_used.entry(node.disk_key.clone()).or_insert(0) += 1;
                node.awaiting_reading = node.load.is_some();
                lock(&self.disk_placed).insert(node.id.clone(), now);
            }
            if let Some((shadow, spare)) = &mut node.barrier {
                if ends_at > *shadow {
                    *spare = minus(*spare, want);
                }
            }
            node.held.push((want, ends_at));
            let end = history.expected_end(&class, node.platform.arch, None, now, ends_at);
            node.running.push((want, end));
            outstanding += 1;
            for key in keys_of(&job) {
                key_holder.insert(key, job.id);
            }
            let mut job = job;
            let chosen_alternative = job
                .request
                .alternatives
                .iter()
                .find(|a| a.platform == node.platform)
                .cloned();
            if let Some(alternative) = chosen_alternative {
                job.request.image = alternative.image;
                job.request.platform = alternative.platform;
                tally.note(node.platform.arch);
            }
            places.push((job, node.id.clone()));
        }
        let moved = self.journal_dispatch(&waits, &places, &made_whole)?;
        let (mut compared, mut differed) = (0, 0);
        for ((job, _), moved) in places.iter().zip(&moved) {
            let Some(difference) = shadowed.remove(&job.id).filter(|_| *moved) else {
                continue;
            };
            compared += 1;
            if let Some(detail) = difference {
                differed += 1;
                self.audit("coordinator", "router_differs", &job.id.to_string(), detail);
            }
        }
        for (job, detail) in stays {
            compared += 1;
            differed += 1;
            self.audit("coordinator", "router_differs", &job.to_string(), detail);
        }
        self.finish.count(compared, differed);
        self.finish.forget_stays(&queued_ids);
        self.finish.show(shown);
        let mut failed = None;
        let mut prepared = Vec::new();
        for ((job, node), moved) in places.iter().zip(moved) {
            if !moved {
                continue;
            }
            match self.prepare(job, Some(node)).await {
                Ok(Some((spec, note))) => prepared.push((job, spec, note)),
                Ok(None) => {}
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        let notes: Vec<CacheNote> = prepared.iter().filter_map(|(_, _, note)| note.clone()).collect();
        self.journal_cache_notes(&notes)?;
        let mut created = Vec::new();
        for (job, spec, _) in &prepared {
            match self.launch(job, spec).await {
                Ok(true) => created.push(job.attempt.id),
                Ok(false) => {}
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        if let Err(e) = self.confirm_all(&created) {
            failed.get_or_insert(e);
        }
        failed.map_or(Ok(()), Err)
    }

    fn journal_dispatch(
        &self,
        waits: &[(AttemptId, String)],
        places: &[(JobStatus, String)],
        made_whole: &[JobId],
    ) -> Result<Vec<bool>, DevqError> {
        if waits.is_empty() && places.is_empty() {
            return Ok(Vec::new());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for (attempt, reason) in waits {
            let change = Change {
                reason: Some(reason),
                ..Change::default()
            };
            self.advance(&tx, *attempt, JobState::Queued, change)?;
        }
        let mut moved = Vec::with_capacity(places.len());
        for (job, node) in places {
            if made_whole.contains(&job.id) {
                store::set_request(&tx, job.id, &job.request)?;
            }
            let change = Change {
                worker: Some(node),
                ..Change::default()
            };
            let advanced = self.advance(&tx, job.attempt.id, JobState::Submitted, change)?;
            if advanced && !job.request.alternatives.is_empty() {
                tx.execute(
                    "UPDATE jobs SET request = ?2 WHERE id = ?1",
                    params![
                        job.id.to_string(),
                        serde_json::to_string(&job.request).map_err(internal)?
                    ],
                )
                .map_err(internal)?;
            }
            moved.push(advanced);
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(moved)
    }

    fn runner_grace_seconds(&self) -> u64 {
        match self.config().server.worker_url {
            Some(_) => self.config().limits.report_retry_seconds,
            None => 0,
        }
    }

    pub(crate) fn cache_plan(
        &self,
        job: &JobStatus,
    ) -> (Vec<CacheMount>, BTreeMap<String, String>) {
        let caches = job
            .request
            .profile
            .as_deref()
            .and_then(|name| self.config().profile(name).ok())
            .map(|profile| profile.caches)
            .unwrap_or_default();
        busfactory_devq_core::cache::plan(&self.config().pool.name, &job.principal, &caches)
    }

    async fn work_volume_options(&self, node: &str) -> Option<Option<BTreeMap<String, String>>> {
        let workers = self.backend.workers().await.ok()?;
        let hostname = workers
            .iter()
            .find(|w| w.id == node)
            .map_or(node, |w| w.hostname.as_str());
        let config = self.config();
        let cleanable = config.pool.node_engines.contains_key(hostname)
            || lock(&self.janitor)
                .as_ref()
                .is_some_and(|janitor| janitor.nodes.contains_key(hostname));
        if !cleanable {
            return None;
        }
        let declared = [hostname, node]
            .into_iter()
            .find_map(|name| config.nodes.get(name));
        Some(declared.and_then(|declared| declared.work_volume.clone()))
    }

    async fn create(&self, job: &JobStatus, node: Option<&str>) -> Result<(), DevqError> {
        let Some((spec, note)) = self.prepare(job, node).await? else {
            return Ok(());
        };
        self.journal_cache_notes(note.as_slice())?;
        if self.launch(job, &spec).await? {
            self.confirm(job.attempt.id)?;
        }
        Ok(())
    }

    fn refuse(&self, attempt: AttemptId, message: String, code: ErrorCode) -> Result<(), DevqError> {
        let outcome = ended(OutcomeKind::InfrastructureFailed, Some(code), &message);
        self.finish(attempt, JobState::InfrastructureFailed, &message, outcome)
    }

    async fn prepare(
        &self,
        job: &JobStatus,
        node: Option<&str>,
    ) -> Result<Option<(ServiceSpec, Option<CacheNote>)>, DevqError> {
        let attempt = job.attempt.id;
        let request = &job.request;
        let image = match self.config().admit(request) {
            Ok(image) => image.reference.clone(),
            Err(e) => {
                self.refuse(attempt, e.message, e.code)?;
                return Ok(None);
            }
        };
        let mut note = None;
        let config = self.config();
        let (key, value) = config
            .pool
            .node_label
            .split_once('=')
            .unwrap_or_default();
        let mut constraints = vec![format!("node.labels.{key}=={value}")];
        constraints.extend(node.map(|id| format!("node.id=={id}")));
        let (caches, cache_env) = self.cache_plan(job);
        let mut spec = ServiceSpec {
            pool: self.config().pool.name.clone(),
            job_id: job.id,
            attempt_id: attempt,
            attempt_number: job.attempt.number,
            image,
            command: request.argv.clone(),
            env: request.env.clone().into_iter().chain(cache_env).collect(),
            resources: request.resources,
            reserve_memory_bytes: request.reserve_memory_bytes,
            pids_limit: request.pids_limit,
            platform: request.platform,
            constraints,
            secrets: Vec::new(),
            gpus: request.gpus,
            caches,
            binds: Vec::new(),
        };
        if let Some(url) = &self.config().server.worker_url {
            self.for_runner(&mut spec, url);
            if let Some(options) = match node {
                Some(id) => self.work_volume_options(id).await,
                None => None,
            } {
                let arch = request.platform.arch.as_str();
                let per_key = options.as_ref().is_none_or(|o| !o.contains_key("device"));
                if request.cache_key.is_some() && !per_key {
                    tracing::warn!(job = %job.id, "the node's work_volume is a device, so the job gets no saved cache volume");
                }
                let kept = request.cache_key.as_ref().filter(|_| per_key).map(|key| {
                    (
                        key,
                        busfactory_devq_core::cache::keep_volume(
                            &self.config().pool.name,
                            &job.principal,
                            arch,
                            key,
                        ),
                    )
                });
                let volume = match (&kept, node) {
                    (Some((key, volume)), Some(id)) => {
                        let started =
                            store::cache_key_start(&*self.readers.get()?, &job.principal, arch, key)?;
                        spec.env.insert("DEVQ_KEEP_KEY".into(), volume.clone());
                        spec.env.insert("DEVQ_KEEP_IMAGE".into(), spec.image.clone());
                        if let Some((state, strikes, generation)) = started {
                            spec.env
                                .insert("DEVQ_KEEP_GENERATION".into(), generation.to_string());
                            if state == "dirty" {
                                spec.env.insert("DEVQ_KEEP_DIRTY".into(), "1".into());
                                spec.env
                                    .insert("DEVQ_KEEP_STRIKES".into(), strikes.to_string());
                            }
                        }
                        if request.cache_reset {
                            spec.env.insert("DEVQ_KEEP_RESET".into(), "1".into());
                        }
                        note = Some(CacheNote {
                            principal: job.principal.clone(),
                            platform: arch.to_string(),
                            key: key.to_string(),
                            node: id.to_string(),
                            volume: volume.clone(),
                        });
                        spec.env.insert("DEVQ_KEEP_WORK".into(), "1".into());
                        volume.clone()
                    }
                    _ => {
                        spec.env.insert("DEVQ_WORK_OWNED".into(), "1".into());
                        format!("devq-work-{attempt}")
                    }
                };
                spec.caches.push(CacheMount {
                    volume,
                    target: "/work".into(),
                    options,
                });
                spec.env.insert("DEVQ_WORK_DIR".into(), "/work".into());
            }
        }
        Ok(Some((spec, note)))
    }

    async fn launch(&self, job: &JobStatus, spec: &ServiceSpec) -> Result<bool, DevqError> {
        match self.backend.create(spec).await {
            Ok(()) => Ok(true),
            Err(e) => match e.kind {
                BackendErrorKind::Rejected | BackendErrorKind::NotOwned => self
                    .refuse(job.attempt.id, e.message, ErrorCode::BackendError)
                    .map(|()| false),
                BackendErrorKind::AlreadyExists
                | BackendErrorKind::Ambiguous
                | BackendErrorKind::Unavailable => {
                    tracing::warn!(job = %job.id, error = %e, "create unconfirmed");
                    Ok(false)
                }
            },
        }
    }

    fn journal_cache_notes(&self, notes: &[CacheNote]) -> Result<(), DevqError> {
        if notes.is_empty() {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        for note in notes {
            store::note_cache_node(
                &tx,
                &note.principal,
                &note.platform,
                &note.key,
                &note.node,
                &note.volume,
                self.clock.now_ms(),
            )?;
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }

    fn confirm_all(&self, attempts: &[AttemptId]) -> Result<(), DevqError> {
        if attempts.is_empty() {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        for attempt in attempts {
            tx.execute(
                "UPDATE attempts SET confirmed = 1 WHERE id = ?1",
                [attempt.to_string()],
            )
            .map_err(internal)?;
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }
}

/// The result in a pool without runners: the engine's exit code is the command's, and there is
/// nobody to bring artifacts back.
fn engine_result(job: &JobStatus, seen: Option<&ServiceObservation>) -> (JobState, JobOutcome) {
    let Some(seen) = seen else {
        let outcome = ended(
            OutcomeKind::Unknown,
            Some(ErrorCode::OutcomeUnknown),
            "lost",
        );
        return (JobState::OutcomeUnknown, outcome);
    };
    let ran_clean = seen.task == TaskState::Complete && seen.exit_code.is_none_or(|c| c == 0);
    let missing = job.request.artifacts.iter().any(|a| a.required);
    let oom = match (seen.oom_killed, seen.exit_code) {
        (Some(true), _) => OomEvidence::Proven,
        (None, Some(137)) => OomEvidence::Suspected,
        _ => OomEvidence::None,
    };
    let (error_code, message) = if oom != OomEvidence::None {
        (Some(ErrorCode::OutOfMemory), seen.message.clone())
    } else if ran_clean && missing {
        let why = "this pool has no runner, so required artifacts cannot be collected";
        (Some(ErrorCode::ArtifactMissing), Some(why.to_string()))
    } else {
        (None, seen.message.clone())
    };
    let succeeded = ran_clean && !missing;
    let outcome = JobOutcome {
        outcome: if succeeded {
            OutcomeKind::Succeeded
        } else {
            OutcomeKind::CommandFailed
        },
        command_exit_code: seen.exit_code,
        error_code,
        message,
        oom,
    };
    let state = if succeeded {
        JobState::Succeeded
    } else {
        JobState::Failed
    };
    (state, outcome)
}

fn unreported_wait_words(host: &str, silent: bool, jobs: u32, cap: Option<u32>) -> Option<String> {
    cap.filter(|cap| silent && jobs >= *cap).map(|cap| {
        format!("{host} runs {jobs} of {cap} jobs, the cap while it sends no load report (pool.unreported_max_jobs)")
    })
}

fn disk_wait_words(
    node: &str,
    used: u32,
    slots: u32,
    group: Option<&str>,
    io_pct: Option<u32>,
) -> String {
    let mut words = format!("waits for disk on {node} ({used}/{slots} heavy");
    if let Some(group) = group {
        words.push_str(&format!(", disk group {group}"));
    }
    if let Some(io) = io_pct {
        words.push_str(&format!(", io pressure {io}%"));
    }
    words.push(')');
    words
}

#[derive(Clone)]
struct CacheNote {
    principal: String,
    platform: String,
    key: String,
    node: String,
    volume: String,
}

fn steady_reason(reason: &str) -> String {
    let rest = reason
        .strip_prefix("number ")
        .and_then(|r| r.split_once(" in the queue, "))
        .map_or(reason, |(_, rest)| rest);
    ["io pressure ", "memory headroom: "]
        .into_iter()
        .fold(rest.to_string(), |text, marker| {
            let mut steady = String::new();
            let mut tail = text.as_str();
            while let Some(at) = tail.find(marker) {
                let (head, after) = tail.split_at(at + marker.len());
                steady.push_str(head);
                tail = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            }
            steady.push_str(tail);
            steady
        })
}

fn with_position(reason: &str, position: u32) -> String {
    match reason
        .strip_prefix("number ")
        .and_then(|r| r.split_once(" in the queue, "))
    {
        Some((_, rest)) => format!("number {position} in the queue, {rest}"),
        None => reason.to_string(),
    }
}

fn backend_error(e: BackendError) -> DevqError {
    DevqError::new(ErrorCode::BackendError, e.message)
}

fn placement_score(
    pool: &Pool,
    total: ResourceRequest,
    free_after: ResourceRequest,
    load: Option<NodeLoad>,
) -> NodeScore {
    let share = |free: u64, of: u64| if of == 0 { 0.0 } else { free as f64 / of as f64 };
    let room = share(free_after.nano_cpus, total.nano_cpus)
        .min(share(free_after.memory_bytes, total.memory_bytes));
    let io_pct = load.map(|l| l.io_pct);
    let cpu_pct = load.map(|l| l.cpu_pct);
    let cpu_busy_pct = load.and_then(|l| l.cpu_busy_pct);
    let pressure = pool.placement_io_weight * f64::from(io_pct.unwrap_or(0)) / 100.0
        + pool.placement_cpu_weight * f64::from(cpu_busy_pct.unwrap_or(0)) / 100.0;
    NodeScore {
        room_permille: (room * 1000.0).round() as i32,
        io_pct,
        cpu_pct,
        cpu_busy_pct,
        total_permille: ((room - pressure) * 1000.0).round() as i32,
    }
}

fn node_fit(pool: &Pool, worker: &WorkerInfo, request: &JobRequest) -> NodeFit {
    let mut blockers = Vec::new();
    if !worker.eligible {
        blockers.push(Blocker::NotEligible);
    }
    if worker.availability != Availability::Ready {
        blockers.push(Blocker::NotReady {
            availability: worker.availability,
        });
    }
    if worker.platform != request.platform {
        blockers.push(Blocker::Platform {
            wanted: request.platform,
            node: worker.platform,
        });
    }
    let reserved = worker.reserved.unwrap_or_default();
    let free_cpus = worker.total.nano_cpus.saturating_sub(reserved.nano_cpus);
    let free_bytes = worker.total.memory_bytes.saturating_sub(reserved.memory_bytes);
    if request.resources.nano_cpus > free_cpus {
        blockers.push(Blocker::Cpu {
            wanted_nano_cpus: request.resources.nano_cpus,
            free_nano_cpus: free_cpus,
        });
    }
    if request.resources.memory_bytes > free_bytes {
        blockers.push(Blocker::Memory {
            wanted_bytes: request.resources.memory_bytes,
            free_bytes,
        });
    }
    if let (Some(wanted_bytes), Some(budget)) = (
        request.disk_bytes,
        worker.disk.and_then(|d| d.budget.map(|b| b.saturating_sub(d.reserved))),
    ) {
        if wanted_bytes > budget {
            blockers.push(Blocker::Disk {
                wanted_bytes,
                free_bytes: budget,
            });
        }
    }
    let score = blockers.is_empty().then(|| {
        let left = ResourceRequest {
            nano_cpus: free_cpus.saturating_sub(request.resources.nano_cpus),
            memory_bytes: free_bytes.saturating_sub(request.resources.memory_bytes),
        };
        placement_score(pool, worker.total, left, worker.load)
    });
    NodeFit {
        worker: worker.id.clone(),
        blockers,
        score,
        finish: None,
    }
}

fn on_roster<'a>(
    workers: &'a [WorkerInfo],
    expected: &'a [String],
) -> impl Iterator<Item = &'a WorkerInfo> {
    workers
        .iter()
        .filter(move |w| w.eligible || expected.iter().any(|n| n.eq_ignore_ascii_case(&w.hostname)))
}

fn out_nodes_holding(
    workers: &[WorkerInfo],
    expected: &[String],
    request: &JobRequest,
) -> Vec<(String, String)> {
    if !request.alternatives.is_empty() {
        return request
            .arms()
            .iter()
            .flat_map(|arm| out_nodes_holding(workers, expected, arm))
            .collect();
    }
    if workers
        .iter()
        .any(|w| w.could_fit(&request.reservation(), request.platform, &request.requires, request.gpus))
    {
        return Vec::new();
    }
    on_roster(workers, expected)
        .filter(|w| !w.eligible)
        .filter(|w| {
            w.could_hold(&request.reservation(), request.platform, &request.requires, request.gpus)
        })
        .map(|w| (w.hostname.clone(), w.ineligible_reasons.join(", ")))
        .collect()
}

fn never_fits(workers: &[WorkerInfo], expected: &[String], request: &JobRequest) -> Option<String> {
    if !request.alternatives.is_empty() {
        let reasons: Vec<Option<String>> = request
            .arms()
            .iter()
            .map(|arm| never_fits(workers, expected, arm))
            .collect();
        return reasons
            .iter()
            .all(Option::is_some)
            .then(|| reasons.into_iter().flatten().collect::<Vec<_>>().join("; "));
    }
    let mut eligible = on_roster(workers, expected).peekable();
    eligible.peek()?;
    let eligible: Vec<&WorkerInfo> = eligible.collect();
    let holds = |w: &&WorkerInfo, requires: &[String], gpus: u32| {
        w.could_hold(&request.reservation(), request.platform, requires, gpus)
    };
    let holds_disk = |w: &WorkerInfo| {
        request
            .disk_bytes
            .is_none_or(|d| w.disk.and_then(|x| x.budget).is_none_or(|b| d <= b))
    };
    if eligible
        .iter()
        .any(|w| holds(w, &request.requires, request.gpus) && holds_disk(w))
    {
        return None;
    }
    if eligible
        .iter()
        .any(|w| holds(w, &request.requires, request.gpus))
    {
        return Some(format!(
            "no eligible worker has a disk budget of {}",
            format_bytes(request.disk_bytes.unwrap_or(0))
        ));
    }
    if eligible.iter().any(|w| holds(w, &request.requires, 0)) {
        let most = eligible.iter().map(|w| w.gpus.total).max().unwrap_or(0);
        let problems: String = eligible
            .iter()
            .filter_map(|w| Some(format!("; {}: {}", w.hostname, w.gpus.problem.as_ref()?)))
            .collect();
        return Some(format!(
            "no eligible worker has {} GPUs (the most one has is {most}){problems}",
            request.gpus
        ));
    }
    if eligible.iter().any(|w| holds(w, &[], request.gpus)) {
        return Some(format!(
            "no eligible worker carries every label the job requires: {}",
            request.requires.join(", ")
        ));
    }
    let kept_for: Vec<String> = eligible
        .iter()
        .filter(|w| !w.exclusive.is_empty())
        .filter(|w| {
            let wanted: Vec<String> = request.requires.iter().chain(&w.exclusive).cloned().collect();
            holds(w, &wanted, request.gpus)
        })
        .map(|w| format!("{} takes only jobs that require {}", w.hostname, w.exclusive.join(", ")))
        .collect();
    if !kept_for.is_empty() {
        return Some(format!("no eligible worker takes it: {}", kept_for.join("; ")));
    }
    Some(format!(
        "no eligible worker can ever hold {} CPUs and {} on {:?}",
        format_cpu(request.resources.nano_cpus),
        format_memory(request.resources.memory_bytes),
        request.platform.arch
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use busfactory_devq_core::clock::FakeClock;
    use busfactory_devq_core::config::Image;
    use busfactory_devq_core::fake::FakeBackend;

    use super::*;

    #[test]
    fn reads_do_not_wait_behind_a_write_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(1_000_000));
        let backend = Arc::new(FakeBackend::new(clock.clone()));
        let mut config = DevqConfig::default();
        config.server.state_dir = dir.path().join("state");
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
        let who = Principal {
            name: "alice".into(),
            operator: false,
        };
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let job = coordinator.submit(&who, &request).unwrap().job_id;
        let writing = lock(&coordinator.db);
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let status = coordinator.status(&who, job).is_ok();
                let listed = coordinator.list(&who, &ListQuery::default()).is_ok();
                let waited = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(coordinator.wait_change(&who, job, 0))
                    .is_ok();
                let released = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(coordinator.release_cancel(&who, job))
                    .is_ok();
                sent.send((status, listed, waited, released)).unwrap();
            });
            let answered = received.recv_timeout(Duration::from_secs(2));
            drop(writing);
            assert_eq!(answered.ok(), Some((true, true, true, true)));
        });
    }

    fn open_pool() -> (tempfile::TempDir, Arc<FakeClock>, Arc<FakeBackend>, Arc<Coordinator>) {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(1_000_000));
        let backend = Arc::new(FakeBackend::new(clock.clone()));
        backend.add_worker(
            "node",
            ResourceRequest {
                nano_cpus: 8_000_000_000,
                memory_bytes: 16 << 30,
            },
        );
        let mut config = DevqConfig::default();
        config.server.state_dir = dir.path().join("state");
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let coordinator =
            Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
        (dir, clock, backend, coordinator)
    }

    fn alice() -> Principal {
        Principal {
            name: "alice".into(),
            operator: false,
        }
    }

    fn submit(coordinator: &Coordinator, key: &str) -> JobId {
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        }))
        .unwrap();
        coordinator.submit(&alice(), &request).unwrap().job_id
    }

    fn heartbeat_stored(coordinator: &Coordinator) -> String {
        lock(&coordinator.db)
            .query_row(
                "SELECT value FROM meta WHERE key = 'heartbeat_ms'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn the_heartbeat_is_written_at_most_once_a_minute_666() {
        let (_dir, clock, _backend, coordinator) = open_pool();
        coordinator.heartbeat();
        let first = heartbeat_stored(&coordinator);
        clock.advance(1_000);
        coordinator.heartbeat();
        clock.advance(1_000);
        coordinator.heartbeat();
        assert_eq!(heartbeat_stored(&coordinator), first);
        clock.advance(60_000);
        coordinator.heartbeat();
        assert_ne!(heartbeat_stored(&coordinator), first);
    }

    #[tokio::test]
    async fn a_journalled_state_change_is_timed_666() {
        let (_dir, clock, _backend, coordinator) = open_pool();
        submit(&coordinator, "k");
        coordinator.reconcile().await.unwrap();
        let now = clock.now_ms();
        assert!(lock(&coordinator.writes).p99(now).is_some());
    }

    #[test]
    fn three_slow_passes_in_a_row_degrade_the_control_plane_670() {
        let (_dir, _clock, _backend, coordinator) = open_pool();
        coordinator.note_pass(5_100);
        coordinator.note_pass(7_000);
        assert_eq!(coordinator.degraded(), None);
        coordinator.note_pass(18_622);
        let why = coordinator.degraded().unwrap();
        assert!(why.contains("3 passes"), "{why}");
        coordinator.note_pass(300);
        assert_eq!(coordinator.degraded(), None);
    }

    #[test]
    fn two_slow_passes_and_a_fast_one_do_not_degrade_670() {
        let (_dir, _clock, _backend, coordinator) = open_pool();
        coordinator.note_pass(6_000);
        coordinator.note_pass(300);
        coordinator.note_pass(6_000);
        coordinator.note_pass(6_000);
        assert_eq!(coordinator.degraded(), None);
    }

    #[tokio::test]
    async fn dispatch_places_nothing_while_degraded_and_says_so_670() {
        let (_dir, _clock, backend, coordinator) = open_pool();
        let job = submit(&coordinator, "k");
        for ms in [5_100, 7_000, 18_622] {
            coordinator.note_pass(ms);
        }
        let held = "held: control plane degraded (3 passes in a row over 5 s)";
        let status = coordinator.status(&alice(), job).unwrap();
        assert!(status.reason.unwrap_or_default().contains(held));
        assert_eq!(coordinator.queue().await.unwrap().held.as_deref(), Some(held));
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", job, 1)).is_none());
        assert_eq!(coordinator.status(&alice(), job).unwrap().state, JobState::Queued);
        assert!(coordinator.queue().await.unwrap().held.is_none());
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", job, 1)).is_some());
    }

    #[tokio::test]
    async fn passes_over_budget_for_five_minutes_are_reported_with_the_slowest_phase_670() {
        let (_dir, clock, _backend, coordinator) = open_pool();
        let prepull = || {
            Some(busfactory_devq_core::slow_pass::SlowPass {
                duration_ms: 3_000,
                slowest_phase: Some("prepull".into()),
                slowest_phase_ms: Some(1_900),
                ..Default::default()
            })
        };
        coordinator.track_budget(prepull());
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
        clock.advance(299_000);
        coordinator.track_budget(prepull());
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
        clock.advance(2_000);
        coordinator.track_budget(prepull());
        let queue = coordinator.queue().await.unwrap();
        let slow = queue.slow_passes.clone().unwrap();
        assert!(slow.contains("prepull"), "{slow}");
        assert!(slow.contains("5 minutes"), "{slow}");
        assert_eq!(queue.warning(), Some(slow));
        coordinator.track_budget(None);
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
    }

    #[tokio::test]
    async fn a_steadily_slow_but_working_journal_still_places_jobs_670() {
        let (_dir, clock, backend, coordinator) = open_pool();
        let job = submit(&coordinator, "k");
        for _ in 0..20 {
            lock(&coordinator.writes).record(clock.now_ms(), 840.0);
        }
        assert_eq!(coordinator.degraded(), None);
        coordinator.reconcile().await.unwrap();
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", job, 1)).is_some());
        assert!(coordinator.queue().await.unwrap().held.is_none());
    }
}
