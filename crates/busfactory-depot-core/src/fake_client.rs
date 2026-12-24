//! A pool as a client sees it, in memory, for the CLI, MCP and screen tests. It applies the same
//! admission, idempotency, transition and retry rules as the contracts say the coordinator does.
//! Tests move jobs by hand; `wait` returns at once.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;

use crate::api::{
    ArtifactInfo, ArtifactList, CancelResponse, ImagesResponse, ListPage, ListQuery, LogPage,
    PoolStatus, QueueResponse, RetryResponse, StageResponse, SubmitResponse, WaitManyResponse,
    WaitResponse,
    WorkersResponse, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT, MAX_WAIT_JOBS,
};
use crate::client::DepotClient;
use crate::clock::{Clock, FakeClock};
use crate::config::{DepotConfig, Image};
use crate::error::{DepotError, ErrorCode};
use crate::id::{AttemptId, JobId};
use crate::job::{AttemptStatus, JobStatus};
use crate::outcome::JobOutcome;
use crate::report::{LogChunk, LogStream};
use crate::request::JobRequest;
use crate::snapshot::LuggageManifest;
use crate::state::JobState;
use crate::worker::WorkerInfo;

pub struct FakeClient {
    pub clock: FakeClock,
    config: DepotConfig,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    jobs: BTreeMap<JobId, Job>,
    keys: BTreeMap<String, JobId>,
    snapshots: Vec<String>,
    workers: Vec<WorkerInfo>,
    cache: Option<crate::api::CacheStatus>,
    dropped: Vec<crate::api::CacheDrop>,
    down: bool,
    refused: BTreeMap<&'static str, ErrorCode>,
}

struct Job {
    status: JobStatus,
    logs: Vec<LogChunk>,
    artifacts: Vec<(ArtifactInfo, Vec<u8>)>,
}

/// A pool with one approved image, `rust`.
impl Default for FakeClient {
    fn default() -> Self {
        let mut config = DepotConfig::default();
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        Self::new(config)
    }
}

fn not_found(job: JobId) -> DepotError {
    DepotError::new(ErrorCode::NotFound, format!("no job {job}"))
}

impl FakeClient {
    pub fn new(config: DepotConfig) -> Self {
        Self {
            clock: FakeClock::at(1_000_000),
            config,
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn up(&self) -> Result<MutexGuard<'_, State>, DepotError> {
        let state = self.lock();
        if state.down {
            return Err(DepotError::new(
                ErrorCode::CoordinatorUnavailable,
                "cannot reach the coordinator",
            ));
        }
        Ok(state)
    }

    fn change<T>(&self, job: JobId, f: impl FnOnce(&mut Job, u64) -> T) -> Result<T, DepotError> {
        let now = self.clock.now_ms();
        let mut state = self.lock();
        let j = state.jobs.get_mut(&job).ok_or_else(|| not_found(job))?;
        Ok(f(j, now))
    }

    fn answer(&self, call: &'static str) -> Result<MutexGuard<'_, State>, DepotError> {
        let state = self.up()?;
        match state.refused.get(call) {
            Some(code) => Err(DepotError::new(*code, format!("{call} did not answer"))),
            None => Ok(state),
        }
    }

    pub fn refuse(&self, call: &'static str, code: ErrorCode) {
        self.lock().refused.insert(call, code);
    }

    pub fn set_cache(&self, status: crate::api::CacheStatus) {
        self.lock().cache = Some(status);
    }

    pub fn dropped(&self) -> Vec<crate::api::CacheDrop> {
        self.lock().dropped.clone()
    }

    /// Makes every call fail as an unreachable coordinator would.
    pub fn set_unavailable(&self, down: bool) {
        self.lock().down = down;
    }

    pub fn set_workers(&self, workers: Vec<WorkerInfo>) {
        self.lock().workers = workers;
    }

    /// Moves a job along the transition table; a move the table forbids is an error.
    pub fn set_state(
        &self,
        job: JobId,
        next: JobState,
        reason: Option<&str>,
    ) -> Result<(), DepotError> {
        self.change(job, |j, now| {
            let s = &mut j.status;
            if !s.state.can_become(next) {
                return Err(DepotError::new(
                    ErrorCode::InvalidState,
                    format!("{} cannot become {}", s.state.as_str(), next.as_str()),
                ));
            }
            s.state = next;
            s.attempt.state = next;
            s.reason = reason.map(str::to_owned);
            s.updated_at_ms = now;
            if next == JobState::Running {
                s.attempt.started_at_ms = Some(now);
            }
            if next.is_terminal() {
                s.attempt.finished_at_ms = Some(now);
            }
            Ok(())
        })?
    }

    pub fn set_worker(&self, job: JobId, worker: &str) -> Result<(), DepotError> {
        self.change(job, |j, _| j.status.attempt.worker_id = Some(worker.into()))
    }

    pub fn set_outcome(&self, job: JobId, outcome: JobOutcome) -> Result<(), DepotError> {
        self.change(job, |j, _| j.status.attempt.outcome = Some(outcome))
    }

    pub fn push_log(&self, job: JobId, stream: LogStream, data: &str) -> Result<(), DepotError> {
        self.change(job, |j, now| {
            let seq = j.logs.len() as u64 + 1;
            j.logs.push(LogChunk {
                seq,
                stream,
                data: data.into(),
                at_ms: now,
            });
        })
    }

    pub fn add_artifact(&self, job: JobId, name: &str, bytes: &[u8]) -> Result<(), DepotError> {
        use sha2::{Digest, Sha256};
        self.change(job, |j, _| {
            let info = ArtifactInfo {
                id: (j.artifacts.len() + 1).to_string(),
                name: name.into(),
                size: bytes.len() as u64,
                sha256: Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            };
            j.artifacts.push((info, bytes.to_vec()));
        })
    }

    fn attempt(number: u32, now: u64) -> AttemptStatus {
        AttemptStatus {
            id: AttemptId::new(),
            number,
            state: JobState::Queued,
            worker_id: None,
            created_at_ms: now,
            started_at_ms: None,
            finished_at_ms: None,
            outcome: None,
            freed_bytes: None,
            leftover_note: None,
            cache_start: None,
            reserved_memory_bytes: None,
            cpu_usec: None,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
        }
    }
}

#[async_trait]
impl DepotClient for FakeClient {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        _archive: &Path,
    ) -> Result<StageResponse, DepotError> {
        let digest = manifest.digest();
        let mut state = self.up()?;
        let already_present = state.snapshots.contains(&digest);
        if !already_present {
            state.snapshots.push(digest.clone());
        }
        Ok(StageResponse {
            digest,
            already_present,
        })
    }

    async fn submit(&self, request: &JobRequest) -> Result<SubmitResponse, DepotError> {
        self.config.admit(request)?;
        let now = self.clock.now_ms();
        let mut state = self.up()?;
        if let Some(id) = state.keys.get(&request.idempotency_key).copied() {
            let s = &state.jobs[&id].status;
            if s.request != *request {
                return Err(DepotError::new(
                    ErrorCode::IdempotencyConflict,
                    format!(
                        "idempotency key {:?} was used for a different request (job {id})",
                        request.idempotency_key
                    ),
                ));
            }
            return Ok(SubmitResponse {
                job_id: id,
                attempt_id: s.attempt.id,
                state: s.state,
                snapshot: request.snapshot.clone(),
                deduplicated: true,
                hint: None,
            });
        }
        if request
            .snapshot
            .as_ref()
            .is_some_and(|d| !state.snapshots.contains(d))
        {
            return Err(DepotError::new(
                ErrorCode::SnapshotInvalid,
                "that snapshot was never staged",
            ));
        }
        if state.jobs.len() >= self.config.pool.max_accepted_jobs as usize {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                "the pool's job limit is reached",
            ));
        }
        let id = JobId::new();
        let attempt = Self::attempt(1, now);
        let attempt_id = attempt.id;
        state.keys.insert(request.idempotency_key.clone(), id);
        state.jobs.insert(
            id,
            Job {
                status: JobStatus {
                    id,
                    state: JobState::Queued,
                    reason: None,
                    attempt,
                    request: request.clone(),
                    principal: "local".into(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    hint: None,
                    placement: None,
                },
                logs: Vec::new(),
                artifacts: Vec::new(),
            },
        );
        Ok(SubmitResponse {
            job_id: id,
            attempt_id,
            state: JobState::Queued,
            snapshot: request.snapshot.clone(),
            deduplicated: false,
            hint: None,
        })
    }

    async fn status(&self, job: JobId) -> Result<JobStatus, DepotError> {
        self.up()?
            .jobs
            .get(&job)
            .map(|j| j.status.clone())
            .ok_or_else(|| not_found(job))
    }

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        let state = self.answer("list")?;
        let limit = query
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT) as usize;
        let mut matches = state
            .jobs
            .values()
            .rev()
            .map(|j| &j.status)
            .filter(|s| query.cursor.is_none_or(|c| s.id < c))
            .filter(|s| query.state.is_none_or(|v| s.state == v))
            .filter(|s| query.project.is_none() || s.request.project == query.project)
            .filter(|s| query.agent.is_none() || s.request.agent == query.agent);
        let jobs: Vec<JobStatus> = matches.by_ref().take(limit).cloned().collect();
        let next_cursor = matches.next().and(jobs.last().map(|j| j.id));
        Ok(ListPage {
            jobs,
            next_cursor,
            observed_at_ms: self.clock.now_ms(),
            workers: Vec::new(),
        })
    }

    async fn wait(&self, job: JobId, _timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        let job = self.status(job).await?;
        Ok(WaitResponse {
            terminal: job.state.is_settled(),
            job,
        })
    }

    async fn wait_change(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        self.wait(job, timeout_ms).await
    }

    async fn wait_many(
        &self,
        jobs: &[JobId],
        all: bool,
        _timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        if jobs.is_empty() || jobs.len() > MAX_WAIT_JOBS {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("wait for between 1 and {MAX_WAIT_JOBS} jobs at a time"),
            ));
        }
        let mut waits = Vec::new();
        for job in jobs {
            let job = self.status(*job).await?;
            waits.push(WaitResponse {
                terminal: job.state.is_settled(),
                job,
            });
        }
        let done = if all {
            waits.iter().all(|w| w.terminal)
        } else {
            waits.iter().any(|w| w.terminal)
        };
        Ok(WaitManyResponse { jobs: waits, done })
    }

    async fn logs(&self, job: JobId, cursor: u64, max_bytes: u32) -> Result<LogPage, DepotError> {
        let state = self.up()?;
        let j = state.jobs.get(&job).ok_or_else(|| not_found(job))?;
        let mut left = max_bytes as usize;
        let mut chunks = Vec::new();
        let mut next_cursor = cursor;
        for chunk in j.logs.iter().filter(|c| c.seq > cursor) {
            // One chunk always goes out, so a small page cannot stall the reader.
            if chunk.data.len() > left && !chunks.is_empty() {
                break;
            }
            left = left.saturating_sub(chunk.data.len());
            next_cursor = chunk.seq;
            chunks.push(chunk.clone());
        }
        Ok(LogPage {
            eof: j.status.state.is_settled() && next_cursor >= j.logs.len() as u64,
            chunks,
            next_cursor,
            truncated: false,
        })
    }

    async fn cancel(&self, job: JobId) -> Result<CancelResponse, DepotError> {
        let state = self.status(job).await?.state;
        // Asking again, or asking about a finished job, changes nothing.
        if state.can_become(JobState::CancelRequested) {
            self.set_state(job, JobState::CancelRequested, None)?;
        }
        Ok(CancelResponse {
            job_id: job,
            state: self.status(job).await?.state,
        })
    }

    async fn force_cancel(&self, job: JobId) -> Result<CancelResponse, DepotError> {
        self.cancel(job).await
    }

    async fn retry(
        &self,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        let status = self.status(job).await?;
        if !status.state.is_settled() {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!(
                    "job {job} is still {}; cancel it or wait for it before a retry",
                    status.state.as_str()
                ),
            ));
        }
        let unknown = status.state == JobState::OutcomeUnknown;
        if unknown && !acknowledge_unknown {
            return Err(DepotError::new(
                ErrorCode::RetryNeedsAcknowledge,
                format!("the outcome of job {job} is unknown and the command may already have run; acknowledge that to retry"),
            ));
        }
        self.change(job, |j, now| {
            let attempt = Self::attempt(status.attempt.number + 1, now);
            let response = RetryResponse {
                job_id: job,
                attempt_id: attempt.id,
                attempt_number: attempt.number,
                previous_attempt_id: status.attempt.id,
                previous_outcome_unknown: unknown,
            };
            j.status.attempt = attempt;
            j.status.state = JobState::Queued;
            j.status.reason = None;
            j.status.updated_at_ms = now;
            j.logs.clear();
            j.artifacts.clear();
            response
        })
    }

    async fn workers(&self) -> Result<WorkersResponse, DepotError> {
        Ok(WorkersResponse {
            workers: self.answer("workers")?.workers.clone(),
            observed_at_ms: self.clock.now_ms(),
            backend_healthy: true,
            backend_error: None,
            ..WorkersResponse::default()
        })
    }

    async fn pool_status(&self) -> Result<PoolStatus, DepotError> {
        drop(self.answer("status")?);
        Ok(PoolStatus {
            observed_at_ms: self.clock.now_ms(),
            report_fields: crate::api::REPORT_FIELDS.iter().map(|f| (*f).to_string()).collect(),
            ..PoolStatus::default()
        })
    }

    async fn cache_status(&self) -> Result<crate::api::CacheStatus, DepotError> {
        Ok(self.answer("cache")?.cache.clone().unwrap_or(crate::api::CacheStatus {
            keys: Vec::new(),
            leftovers: Vec::new(),
            over_budget: Vec::new(),
            idle_days: 7,
            max_bytes_per_node: 0,
            engine_nodes: None,
        }))
    }

    async fn cache_drop(&self, drop: &crate::api::CacheDrop) -> Result<crate::api::CacheDropped, DepotError> {
        let mut state = self.up()?;
        let known = state.cache.as_ref().is_some_and(|c| {
            c.keys.iter().any(|k| drop.key.as_ref().is_none_or(|key| &k.key == key) && drop.pr.is_none_or(|pr| k.pr == Some(pr)))
        });
        if !known {
            return Err(DepotError::new(ErrorCode::NotFound, "no such cache key"));
        }
        state.dropped.push(drop.clone());
        Ok(crate::api::CacheDropped { keys: drop.key.iter().cloned().collect(), volumes: 0, bytes: 0, jobs_cancelled: 0, destroying: Vec::new() })
    }

    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        let state = self.answer("queue")?;
        let queued: Vec<JobStatus> = state
            .jobs
            .values()
            .map(|j| j.status.clone())
            .filter(|s| s.state == JobState::Queued)
            .collect();
        let outstanding = state
            .jobs
            .values()
            .filter(|j| j.status.state.is_outstanding())
            .count();
        Ok(QueueResponse::build(
            &self.config,
            &state.workers,
            &queued,
            None,
            outstanding,
            self.clock.now_ms(),
        ))
    }

    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        drop(self.up()?);
        Ok(ImagesResponse {
            images: self.config.images.clone(),
        })
    }

    async fn artifacts(&self, job: JobId) -> Result<ArtifactList, DepotError> {
        let state = self.up()?;
        let j = state.jobs.get(&job).ok_or_else(|| not_found(job))?;
        Ok(ArtifactList {
            artifacts: j.artifacts.iter().map(|a| a.0.clone()).collect(),
        })
    }

    async fn fetch_artifact(
        &self,
        job: JobId,
        artifact: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError> {
        let bytes = {
            let state = self.up()?;
            let j = state.jobs.get(&job).ok_or_else(|| not_found(job))?;
            j.artifacts
                .iter()
                .find(|a| a.0.id == artifact)
                .map(|a| a.1.clone())
                .ok_or_else(|| {
                    DepotError::new(
                        ErrorCode::NotFound,
                        format!("job {job} has no artifact {artifact:?}"),
                    )
                })?
        };
        out.write_all(&bytes)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("writing the artifact: {e}")))
    }
}
