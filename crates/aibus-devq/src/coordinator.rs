//! The one active coordinator of a pool (#412). It journals what it is about to do before it does
//! it, and then only moves a job on what the [`Backend`] shows: nothing is ever run locally, and
//! nothing whose outcome is unknown is run again unless somebody asks.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aibus_devq_core::api::{
    CancelResponse, HealthResponse, ListPage, ListQuery, LogPage, RetryResponse, StageResponse,
    SubmitResponse, WaitResponse, WorkersResponse, API_VERSION, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT,
    MAX_LOG_PAGE_BYTES, MAX_WAIT_MS,
};
use aibus_devq_core::backend::{
    service_name, Backend, BackendError, BackendErrorKind, PendingReason, ServiceObservation,
    ServiceSpec, TaskState, LABEL_ATTEMPT, LABEL_JOB, MAX_ATTEMPTS,
};
use aibus_devq_core::clock::Clock;
use aibus_devq_core::config::DevqConfig;
use aibus_devq_core::report::{LogChunk, LogStream};
use aibus_devq_core::resources::{format_bytes, format_cpu, parse_bytes};
use aibus_devq_core::snapshot::{unpack, SnapshotLimits, SnapshotManifest};
use aibus_devq_core::{
    AttemptId, DevqError, ErrorCode, JobId, JobOutcome, JobRequest, JobState, JobStatus,
    OomEvidence, OutcomeKind, WorkerInfo,
};
use rusqlite::{params, Connection};
use tokio::sync::{watch, Notify};

use crate::auth::Principal;
use crate::store::{self, int, internal, Record};

/// How often the loop looks at the backend when nothing wakes it.
const TICK: Duration = Duration::from_secs(1);

pub struct Coordinator {
    config: DevqConfig,
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    db: Mutex<Connection>,
    /// Bumped on every journalled change, for waiters.
    changed: watch::Sender<u64>,
    /// Wakes the loop early after a submission, cancel or retry.
    wake: Notify,
    /// One reconciliation at a time.
    tick: tokio::sync::Mutex<()>,
    /// `None` while the backend answers, else what it said.
    backend_error: Mutex<Option<String>>,
    seen_workers: Mutex<Vec<WorkerInfo>>,
    /// Attempts past their start deadline whose stop is not confirmed yet.
    expiring: Mutex<HashSet<AttemptId>>,
    /// Held for the life of the coordinator; the locks go when the files close.
    _locks: Vec<File>,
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
        make(&dir.join("snapshots"))?;
        make(&dir.join("staging"))?;
        let mut locks = vec![exclusive(&dir.join("coordinator.lock"))?];
        if let Some(pool_locks) = pool_locks {
            make(pool_locks)?;
            locks.push(exclusive(
                &pool_locks.join(format!("{}.lock", config.pool.name)),
            )?);
        }
        let db = store::open(&dir.join("journal.sqlite"), &config.pool.name)?;
        Ok(Arc::new(Self {
            config,
            backend,
            clock,
            db: Mutex::new(db),
            changed: watch::Sender::new(0),
            wake: Notify::new(),
            tick: tokio::sync::Mutex::new(()),
            backend_error: Mutex::new(Some("the backend has not been asked yet".into())),
            seen_workers: Mutex::default(),
            expiring: Default::default(),
            _locks: locks,
        }))
    }

    pub fn config(&self) -> &DevqConfig {
        &self.config
    }

    /// Reconciles until the future is dropped.
    pub async fn run(&self) {
        loop {
            if let Err(e) = self.reconcile().await {
                tracing::error!(error = %e, "reconciliation failed");
            }
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(TICK) => {}
            }
        }
    }

    fn touched(&self) {
        self.changed.send_modify(|n| *n += 1);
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
        let outcome = change
            .outcome
            .map(|o| serde_json::to_string(&o))
            .transpose()
            .map_err(internal)?;
        db.execute(
            "UPDATE attempts SET state = ?2, reason = ?3, worker_id = COALESCE(?4, worker_id),
                 updated_ms = ?5, started_ms = COALESCE(started_ms, ?6),
                 finished_ms = COALESCE(finished_ms, ?7), outcome = COALESCE(?8, outcome)
             WHERE id = ?1",
            params![
                id,
                next.as_str(),
                change.reason,
                change.worker,
                now,
                started,
                finished,
                outcome
            ],
        )
        .map_err(internal)?;
        if moves {
            db.execute(
                "INSERT INTO events (id, attempt_id, at_ms, state, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![AttemptId::new().to_string(), id, now, next.as_str(), change.reason],
            )
            .map_err(internal)?;
        }
        self.touched();
        Ok(moves)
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
            if job.request != *request {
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
            });
        }
        self.config.admit(request)?;
        let tx = db.transaction().map_err(internal)?;
        if let Some(digest) = &request.snapshot {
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
                 WHERE a.finished_ms IS NULL",
                [],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if open >= self.config.pool.max_accepted_jobs {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
                format!("the pool already holds {open} unfinished jobs, its limit"),
            ));
        }
        let job = JobId::new();
        // The job row first, for the foreign key; its attempt id follows in the same transaction.
        tx.execute(
            "INSERT INTO jobs (id, principal, idempotency_key, request, attempt_id, created_ms)
             VALUES (?1, ?2, ?3, ?4, '', ?5)",
            params![
                job.to_string(),
                who.name,
                request.idempotency_key,
                serde_json::to_string(request).map_err(internal)?,
                int(self.clock.now_ms()),
            ],
        )
        .map_err(internal)?;
        let attempt = self.insert_attempt(&tx, job, 1)?;
        tx.execute(
            "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
            [job.to_string(), attempt.to_string()],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        self.touched();
        self.wake.notify_one();
        Ok(SubmitResponse {
            job_id: job,
            attempt_id: attempt,
            state: JobState::Queued,
            snapshot: request.snapshot.clone(),
            deduplicated: false,
        })
    }

    pub fn status(&self, who: &Principal, job: JobId) -> Result<JobStatus, DevqError> {
        Ok(owned(&lock(&self.db), who, job)?.job)
    }

    pub fn list(&self, who: &Principal, query: &ListQuery) -> Result<ListPage, DevqError> {
        let limit = query
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT);
        let owner = (!who.operator).then_some(who.name.as_str());
        let mut jobs = store::list(&lock(&self.db), owner, query, limit + 1)?;
        let more = jobs.len() > limit as usize;
        jobs.truncate(limit as usize);
        Ok(ListPage {
            next_cursor: jobs.last().filter(|_| more).map(|j| j.id),
            jobs,
            observed_at_ms: self.clock.now_ms(),
        })
    }

    /// Returns when the job settles or after `timeout_ms`, whichever is first. Never touches the job.
    pub async fn wait(
        &self,
        who: &Principal,
        job: JobId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DevqError> {
        let mut changed = self.changed.subscribe();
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

    /// Output of the latest attempt after `cursor`: from the journal once it was collected, from
    /// the backend while the task is up.
    pub async fn logs(
        &self,
        who: &Principal,
        job: JobId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DevqError> {
        let (record, (mut chunks, mut truncated)) = {
            let db = lock(&self.db);
            let record = owned(&db, who, job)?;
            let kept = store::logs(&db, &record.job.attempt.id.to_string())?;
            (record, kept)
        };
        let settled = record.job.state.is_settled();
        if chunks.is_empty() && !settled && record.confirmed {
            let name = service_name(&self.config.pool.name, job, record.job.attempt.number);
            let (live, cut) = self.output(&name).await.map_err(|e| {
                DevqError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("cannot read the output now: {e}"),
                )
            })?;
            chunks = live;
            truncated = cut;
        }
        let end = chunks.last().map_or(0, |c| c.seq);
        let mut left = max_bytes.min(MAX_LOG_PAGE_BYTES) as usize;
        let mut page = Vec::new();
        let mut next_cursor = cursor;
        for chunk in chunks.into_iter().filter(|c| c.seq > cursor) {
            // One chunk always goes out, so a small page cannot stall the reader.
            if chunk.data.len() > left && !page.is_empty() {
                break;
            }
            left = left.saturating_sub(chunk.data.len());
            next_cursor = chunk.seq;
            page.push(chunk);
        }
        Ok(LogPage {
            eof: settled && next_cursor >= end,
            chunks: page,
            next_cursor,
            truncated,
        })
    }

    /// A task's output up to the pool's log limit, and whether the limit cut it.
    async fn output(&self, name: &str) -> Result<(Vec<LogChunk>, bool), BackendError> {
        let limit = parse_bytes(&self.config.limits.max_log_per_job).unwrap_or(0);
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
        let db = lock(&self.db);
        let record = owned(&db, who, job)?;
        let attempt = record.job.attempt.id;
        let queued = record.job.state == JobState::Queued;
        self.advance(&db, attempt, JobState::CancelRequested, Change::default())?;
        if queued {
            let outcome = ended(
                OutcomeKind::Cancelled,
                None,
                "cancelled before it was submitted",
            );
            self.advance(
                &db,
                attempt,
                JobState::Cancelled,
                Change {
                    outcome: Some(outcome),
                    ..Change::default()
                },
            )?;
        }
        let state = owned(&db, who, job)?.job.state;
        drop(db);
        self.wake.notify_one();
        Ok(CancelResponse { job_id: job, state })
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
        let number = status.attempt.number + 1;
        if number > MAX_ATTEMPTS {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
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
        drop(db);
        self.touched();
        self.wake.notify_one();
        Ok(RetryResponse {
            job_id: job,
            attempt_id: attempt,
            attempt_number: number,
            previous_outcome_unknown: unknown,
        })
    }

    pub fn health(&self) -> HealthResponse {
        let backend_error = lock(&self.backend_error).clone();
        HealthResponse {
            pool: self.config.pool.name.clone(),
            api_version: API_VERSION.into(),
            backend_healthy: backend_error.is_none(),
            backend_error,
        }
    }

    /// What the backend says now, else the last list it gave, marked unhealthy.
    pub async fn workers(&self) -> WorkersResponse {
        let (workers, backend_error) = match self.backend.workers().await {
            Ok(workers) => {
                *lock(&self.seen_workers) = workers.clone();
                (workers, None)
            }
            Err(e) => (lock(&self.seen_workers).clone(), Some(e.message)),
        };
        WorkersResponse {
            workers,
            observed_at_ms: self.clock.now_ms(),
            backend_healthy: backend_error.is_none(),
            backend_error,
        }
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
            max_bytes: parse_bytes(&self.config.limits.max_snapshot)?,
            ..SnapshotLimits::default()
        };
        unpack(archive, manifest, digest, None, &limits)?;
        let dir = self.config.server.state_dir.join("snapshots");
        let io = |e: std::io::Error| {
            DevqError::new(ErrorCode::Internal, format!("storing the snapshot: {e}"))
        };
        let db = lock(&self.db);
        let already_present = snapshot_known(&db, digest)?;
        if !already_present {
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
        snapshot_known(&lock(&self.db), digest)
    }

    /// Where uploads are written before [`Self::stage`] takes them.
    pub fn staging_dir(&self) -> PathBuf {
        self.config.server.state_dir.join("staging")
    }

    /// One pass: expire, follow what was submitted, tidy up, then submit more.
    pub async fn reconcile(&self) -> Result<(), DevqError> {
        let _one = self.tick.lock().await;
        let health = self.backend.health().await;
        {
            let mut error = lock(&self.backend_error);
            let now = health.as_ref().err().map(|e| e.message.clone());
            if *error != now {
                *error = now;
                self.touched();
            }
        }
        self.expire_queued()?;
        if health.is_err() {
            // Nothing is placed and nothing is concluded while the manager is away.
            return Ok(());
        }
        let outstanding: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let records = store::in_states(&lock(&self.db), &outstanding)?;
        for record in records {
            if let Err(e) = self.follow(&record).await {
                tracing::warn!(job = %record.job.id, error = %e, "could not follow the job");
            }
        }
        self.sweep().await?;
        self.dispatch().await
    }

    fn queue_expired(&self, job: &JobStatus) -> bool {
        let limit = job
            .request
            .queue_timeout_seconds
            .unwrap_or(self.config.limits.queue_timeout_seconds);
        self.clock
            .now_ms()
            .saturating_sub(job.attempt.created_at_ms)
            >= limit.saturating_mul(1000)
    }

    fn expire_queued(&self) -> Result<(), DevqError> {
        let db = lock(&self.db);
        for Record { job, .. } in store::in_states(&db, &[JobState::Queued])? {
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
                self.advance(&db, job.attempt.id, JobState::TimedOut, change)?;
            }
        }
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

    /// Stops the service, then journals the end. If the stop fails nothing is concluded.
    async fn stop(
        &self,
        name: &str,
        attempt: AttemptId,
        state: JobState,
        reason: &str,
        outcome: JobOutcome,
    ) -> Result<(), DevqError> {
        self.backend.remove(name).await.map_err(backend_error)?;
        self.finish(attempt, state, reason, outcome)
    }

    /// Stops a service that never started in time, such as one whose image pull hangs. The attempt
    /// is remembered until the stop is confirmed, which can take several passes.
    async fn give_up_starting(&self, name: &str, attempt: AttemptId) -> Result<(), DevqError> {
        lock(&self.expiring).insert(attempt);
        let message = "did not start within its queue timeout";
        let outcome = ended(
            OutcomeKind::TimedOut,
            Some(ErrorCode::QueueTimeout),
            message,
        );
        self.stop(name, attempt, JobState::TimedOut, message, outcome)
            .await?;
        lock(&self.expiring).remove(&attempt);
        Ok(())
    }

    /// Brings one outstanding attempt up to date with the backend.
    async fn follow(&self, record: &Record) -> Result<(), DevqError> {
        let job = &record.job;
        let attempt = job.attempt.id;
        let name = service_name(&self.config.pool.name, job.id, job.attempt.number);
        let seen = self.backend.inspect(&name).await.map_err(backend_error)?;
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
            self.confirm(attempt)?;
        }
        // Read again: a cancel may have arrived while the backend was answering.
        let state = store::job(&lock(&self.db), job.id)?.map_or(job.state, |r| r.job.state);
        let finished = seen
            .as_ref()
            .is_some_and(|s| matches!(s.task, TaskState::Complete | TaskState::Failed));

        // A command that ended before the stop arrived keeps its result.
        if state == JobState::CancelRequested && !finished {
            let outcome = ended(OutcomeKind::Cancelled, None, "cancelled on request");
            return self
                .stop(
                    &name,
                    attempt,
                    JobState::Cancelled,
                    "cancelled on request",
                    outcome,
                )
                .await;
        }

        // Asked to stop and not confirmed: whatever the record reads now is the removal's doing.
        if lock(&self.expiring).contains(&attempt) && !finished {
            return self.give_up_starting(&name, attempt).await;
        }

        let Some(seen) = seen else {
            return match state {
                // The intent is journalled and no service ever showed: it was not created (only
                // devq removes them), so creating under the same name cannot run it twice.
                JobState::Submitted if !record.confirmed && self.queue_expired(job) => {
                    let message = "could not be submitted within its queue timeout";
                    let outcome = ended(
                        OutcomeKind::TimedOut,
                        Some(ErrorCode::QueueTimeout),
                        message,
                    );
                    self.finish(attempt, JobState::TimedOut, message, outcome)
                }
                JobState::Submitted if !record.confirmed => self.create(job).await,
                JobState::OutcomeUnknown => Ok(()),
                _ => {
                    let change = Change {
                        reason: Some("the service disappeared"),
                        ..Change::default()
                    };
                    self.advance(&lock(&self.db), attempt, JobState::OutcomeUnknown, change)
                        .map(drop)
                }
            };
        };

        if !finished {
            let started = job.attempt.started_at_ms;
            let ran_out = started.is_some_and(|at| {
                self.clock.now_ms().saturating_sub(at)
                    >= job.request.execution_timeout_seconds.saturating_mul(1000)
            });
            if ran_out {
                let message = "ran longer than its execution timeout";
                let outcome = ended(
                    OutcomeKind::TimedOut,
                    Some(ErrorCode::ExecutionTimeout),
                    message,
                );
                return self
                    .stop(&name, attempt, JobState::TimedOut, message, outcome)
                    .await;
            }
            if started.is_none()
                && !matches!(seen.task, TaskState::Running)
                && self.queue_expired(job)
            {
                return self.give_up_starting(&name, attempt).await;
            }
            if matches!(seen.task, TaskState::Pending(_)) {
                let workers = self.backend.workers().await.map_err(backend_error)?;
                if let Some(message) = never_fits(&workers, &job.request) {
                    let outcome = ended(
                        OutcomeKind::Unschedulable,
                        Some(ErrorCode::Unschedulable),
                        &message,
                    );
                    return self
                        .stop(&name, attempt, JobState::Unschedulable, &message, outcome)
                        .await;
                }
            }
        }

        /// The engine's words, else ours.
        fn why(seen: &ServiceObservation) -> Option<String> {
            seen.message.clone().or_else(|| {
                let words = match seen.task {
                    TaskState::Pending(PendingReason::InsufficientResources) => {
                        "waiting for another job to free capacity"
                    }
                    TaskState::Pending(PendingReason::NoSuitableNode) => {
                        "no eligible node right now"
                    }
                    TaskState::Pending(PendingReason::ImagePull) => "pulling the image",
                    TaskState::Rejected => "the node refused the task",
                    TaskState::Shutdown => "the task was shut down from outside devq",
                    TaskState::Orphaned => "the worker holding the task stopped answering",
                    TaskState::Unknown => "the service has no visible task",
                    _ => return None,
                };
                Some(words.to_string())
            })
        }
        let reason = why(&seen);
        let change = Change {
            reason: reason.as_deref(),
            worker: seen.worker_id.as_deref(),
            outcome: None,
        };
        match seen.task.job_state() {
            JobState::Collecting => self.collect(job, &name, &seen).await,
            JobState::InfrastructureFailed => {
                let message = reason.clone().unwrap_or_default();
                let outcome = ended(
                    OutcomeKind::InfrastructureFailed,
                    Some(ErrorCode::BackendError),
                    &message,
                );
                self.stop(
                    &name,
                    attempt,
                    JobState::InfrastructureFailed,
                    &message,
                    outcome,
                )
                .await
            }
            next => self
                .advance(&lock(&self.db), attempt, next, change)
                .map(drop),
        }
    }

    /// Keeps the output, journals the result and only then removes the service. Until #416 puts a
    /// runner in the image, the engine's exit code is the result.
    async fn collect(
        &self,
        job: &JobStatus,
        name: &str,
        seen: &ServiceObservation,
    ) -> Result<(), DevqError> {
        let attempt = job.attempt.id;
        {
            let change = Change {
                worker: seen.worker_id.as_deref(),
                ..Change::default()
            };
            self.advance(&lock(&self.db), attempt, JobState::Collecting, change)?;
        }
        let (chunks, truncated) = self.output(name).await.map_err(backend_error)?;
        let succeeded = seen.task == TaskState::Complete && seen.exit_code.is_none_or(|c| c == 0);
        let oom = match (seen.oom_killed, seen.exit_code) {
            (Some(true), _) => OomEvidence::Proven,
            (None, Some(137)) => OomEvidence::Suspected,
            _ => OomEvidence::None,
        };
        let outcome = JobOutcome {
            outcome: if succeeded {
                OutcomeKind::Succeeded
            } else {
                OutcomeKind::CommandFailed
            },
            command_exit_code: seen.exit_code,
            error_code: (oom != OomEvidence::None).then_some(ErrorCode::OutOfMemory),
            message: seen.message.clone(),
            oom,
        };
        let state = if succeeded {
            JobState::Succeeded
        } else {
            JobState::Failed
        };
        {
            let mut db = lock(&self.db);
            let tx = db.transaction().map_err(internal)?;
            let id = attempt.to_string();
            for c in &chunks {
                let stream = match c.stream {
                    LogStream::Stdout => "stdout",
                    LogStream::Stderr => "stderr",
                };
                tx.execute(
                    "INSERT OR REPLACE INTO logs (attempt_id, seq, stream, data, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, int(c.seq), stream, c.data, int(c.at_ms)],
                )
                .map_err(internal)?;
            }
            tx.execute(
                "UPDATE attempts SET logs_truncated = ?2 WHERE id = ?1",
                params![id, truncated],
            )
            .map_err(internal)?;
            let change = Change {
                outcome: Some(outcome),
                ..Change::default()
            };
            self.advance(&tx, attempt, state, change)?;
            tx.commit().map_err(internal)?;
        }
        self.touched();
        self.backend.remove(name).await.map_err(backend_error)
    }

    /// Removes this pool's services that nothing waits for any more: their attempt ended, or was
    /// replaced by a retry somebody asked for. Services the journal does not know are left alone.
    async fn sweep(&self) -> Result<(), DevqError> {
        for seen in self.backend.list_owned().await.map_err(backend_error)? {
            let (Some(job), Some(attempt)) =
                (seen.labels.get(LABEL_JOB), seen.labels.get(LABEL_ATTEMPT))
            else {
                continue;
            };
            let Ok(job) = job.parse::<JobId>() else {
                continue;
            };
            let Some(record) = store::job(&lock(&self.db), job)? else {
                tracing::warn!(service = %seen.name, "a service this journal does not know; left alone");
                continue;
            };
            let current = record.job.attempt.id.to_string() == *attempt;
            if !current || record.job.state.is_terminal() {
                self.backend
                    .remove(&seen.name)
                    .await
                    .map_err(backend_error)?;
            }
        }
        Ok(())
    }

    /// Submits queued jobs in submission order while there is room under the service ceiling.
    async fn dispatch(&self) -> Result<(), DevqError> {
        let (queued, mut outstanding) = {
            let db = lock(&self.db);
            let outstanding: Vec<JobState> = JobState::ALL
                .into_iter()
                .filter(|s| s.is_outstanding())
                .collect();
            (
                store::in_states(&db, &[JobState::Queued])?,
                store::in_states(&db, &outstanding)?.len(),
            )
        };
        if queued.is_empty() {
            return Ok(());
        }
        let workers = self.backend.workers().await.map_err(backend_error)?;
        *lock(&self.seen_workers) = workers.clone();
        for Record { job, .. } in queued {
            if let Some(message) = never_fits(&workers, &job.request) {
                let outcome = ended(
                    OutcomeKind::Unschedulable,
                    Some(ErrorCode::Unschedulable),
                    &message,
                );
                self.finish(job.attempt.id, JobState::Unschedulable, &message, outcome)?;
                continue;
            }
            if outstanding >= self.config.pool.max_outstanding_services as usize {
                continue;
            }
            // The intent, on disk, before the side effect. A cancel that got here first wins.
            if !self.advance(
                &lock(&self.db),
                job.attempt.id,
                JobState::Submitted,
                Change::default(),
            )? {
                continue;
            }
            outstanding += 1;
            self.create(&job).await?;
        }
        Ok(())
    }

    async fn create(&self, job: &JobStatus) -> Result<(), DevqError> {
        let attempt = job.attempt.id;
        let refuse = |message: String, code: ErrorCode| {
            let outcome = ended(OutcomeKind::InfrastructureFailed, Some(code), &message);
            self.finish(attempt, JobState::InfrastructureFailed, &message, outcome)
        };
        let request = &job.request;
        // The pool's rules may have changed since the job was accepted.
        let image = match self.config.admit(request) {
            Ok(image) => image.reference.clone(),
            Err(e) => return refuse(e.message, e.code),
        };
        let (key, value) = self
            .config
            .pool
            .node_label
            .split_once('=')
            .unwrap_or_default();
        let spec = ServiceSpec {
            pool: self.config.pool.name.clone(),
            job_id: job.id,
            attempt_id: attempt,
            attempt_number: job.attempt.number,
            image,
            command: request.argv.clone(),
            env: request.env.clone(),
            resources: request.resources,
            pids_limit: request.pids_limit,
            platform: request.platform,
            constraints: vec![format!("node.labels.{key}=={value}")],
            secrets: Vec::new(),
        };
        match self.backend.create(&spec).await {
            Ok(()) => self.confirm(attempt),
            Err(e) => match e.kind {
                BackendErrorKind::Rejected | BackendErrorKind::NotOwned => {
                    refuse(e.message, ErrorCode::BackendError)
                }
                // It may exist: the next pass looks it up by name before doing anything else.
                BackendErrorKind::AlreadyExists
                | BackendErrorKind::Ambiguous
                | BackendErrorKind::Unavailable => {
                    tracing::warn!(job = %job.id, error = %e, "create unconfirmed");
                    Ok(())
                }
            },
        }
    }
}

fn backend_error(e: BackendError) -> DevqError {
    DevqError::new(ErrorCode::BackendError, e.message)
}

/// Why no eligible worker could hold the job even when empty. With no eligible worker in sight at
/// all the answer is "wait": nodes come and go.
fn never_fits(workers: &[WorkerInfo], request: &JobRequest) -> Option<String> {
    let mut eligible = workers.iter().filter(|w| w.eligible).peekable();
    eligible.peek()?;
    if eligible.any(|w| w.could_fit(&request.resources, request.platform)) {
        return None;
    }
    Some(format!(
        "no eligible worker can ever hold {} CPUs and {} on {:?}",
        format_cpu(request.resources.nano_cpus),
        format_bytes(request.resources.memory_bytes),
        request.platform.arch
    ))
}
