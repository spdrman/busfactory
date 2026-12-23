//! The coordinator's end of the runner protocol (#417, see [`busfactory_devq_core::report`]). A job's
//! token is good for its own attempt only, and everything a runner sends is treated as a claim by
//! an untrusted job: bounded while it arrives, digests recomputed, names checked.

use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use busfactory_devq_core::api::{ArtifactInfo, ArtifactList};
use busfactory_devq_core::backend::{SecretMount, ServiceObservation, ServiceSpec, TaskState};
use busfactory_devq_core::report::{
    artifact_matcher, FinalReport, LogAck, LogChunk, RunnerManifest, ATTEMPT_ENV,
    MAX_ARTIFACT_FILES, RUNNER_PATH, URL_ENV,
};
use busfactory_devq_core::request::is_safe_relative;
use busfactory_devq_core::resources::parse_bytes;
use busfactory_devq_core::snapshot::is_digest;
use busfactory_devq_core::{
    AttemptId, DevqError, ErrorCode, JobId, JobOutcome, JobState, JobStatus, OomEvidence,
    OutcomeKind,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{ended, lock, owned, Coordinator};
use crate::auth::Principal;
use crate::store::{self, int, internal};

/// The secret that job tokens are derived from, made on the first start.
pub(super) fn key(state_dir: &Path) -> Result<Vec<u8>, DevqError> {
    let path = state_dir.join("runner.key");
    let bad = |e: std::io::Error| {
        DevqError::new(ErrorCode::InvalidConfig, format!("{}: {e}", path.display()))
    };
    if !path.exists() {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let key: [u8; 32] = rand::random();
        std::io::Write::write_all(&mut options.open(&path).map_err(bad)?, &key).map_err(bad)?;
    }
    let key = std::fs::read(&path).map_err(bad)?;
    if key.len() != 32 {
        return Err(DevqError::new(
            ErrorCode::InvalidConfig,
            format!("{} is damaged", path.display()),
        ));
    }
    Ok(key)
}

impl Coordinator {
    /// Derived rather than stored, so a create that is repeated after a crash hands out the same
    /// token as the first one did.
    pub(super) fn job_token(&self, attempt: AttemptId) -> String {
        let mut hash = Sha256::new();
        hash.update(&self.runner_key);
        hash.update(attempt.to_string());
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Turns a service spec into one that starts the runner: the argv and the job's environment
    /// travel in the manifest, the token and CA as secrets.
    pub(super) fn for_runner(&self, spec: &mut ServiceSpec, url: &str) {
        let attempt = spec.attempt_id;
        spec.command = vec![RUNNER_PATH.into()];
        spec.env = BTreeMap::from([
            (URL_ENV.to_string(), url.to_string()),
            (ATTEMPT_ENV.to_string(), attempt.to_string()),
        ]);
        spec.secrets = vec![SecretMount {
            secret: format!("devq-token-{attempt}"),
            target: "devq-token".into(),
            data: Some(self.job_token(attempt)),
        }];
        if let Some(dir) = &self.config().server.spool_dir {
            let own = dir.join(attempt.to_string());
            if let Err(e) = std::fs::create_dir_all(&own).and_then(|()| {
                std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o777))
            }) {
                tracing::warn!(error = %e, dir = %own.display(), "cannot make the job's spool directory");
            }
            spec.binds
                .push((own.display().to_string(), "/spool".into()));
            spec.env.insert("DEVQ_SPOOL_DIR".into(), "/spool".into());
        }
        if let Some(ca) = &self.worker_ca {
            spec.secrets.push(SecretMount {
                secret: format!("devq-ca-{attempt}"),
                target: "devq-ca".into(),
                data: Some(ca.clone()),
            });
        }
    }

    /// The job behind a runner's request. The attempt has to be the job's current one and not over.
    pub fn runner(
        &self,
        attempt: &str,
        authorization: Option<&str>,
    ) -> Result<JobStatus, DevqError> {
        let refused = || DevqError::new(ErrorCode::Unauthenticated, "not this attempt's token");
        let attempt: AttemptId = attempt.parse().map_err(|_| refused())?;
        let token = authorization
            .and_then(|h| h.strip_prefix("Bearer "))
            .ok_or_else(refused)?;
        if !bool::from(
            token
                .trim()
                .as_bytes()
                .ct_eq(self.job_token(attempt).as_bytes()),
        ) {
            return Err(refused());
        }
        let db = lock(&self.db);
        let job: String = db
            .query_row(
                "SELECT job_id FROM attempts WHERE id = ?1",
                [attempt.to_string()],
                |r| r.get(0),
            )
            .map_err(|_| refused())?;
        let job = store::job(&db, job.parse::<JobId>()?)?
            .ok_or_else(refused)?
            .job;
        let past_grace = job.state == JobState::OutcomeUnknown
            && self.clock.now_ms().saturating_sub(job.updated_at_ms)
                >= self.config().limits.report_grace_seconds.saturating_mul(1000);
        if job.attempt.id != attempt || job.state.is_terminal() || past_grace {
            return Err(DevqError::new(
                ErrorCode::InvalidState,
                "that attempt is over",
            ));
        }
        Ok(job)
    }

    pub fn runner_manifest(&self, job: &JobStatus) -> Result<RunnerManifest, DevqError> {
        let request = &job.request;
        let (_, cache_env) = self.cache_plan(job);
        Ok(RunnerManifest {
            job_id: job.id,
            attempt_id: job.attempt.id,
            argv: request.argv.clone(),
            cwd: request.cwd.clone(),
            env: request.env.clone().into_iter().chain(cache_env).collect(),
            snapshot: request.snapshot.clone(),
            extra_snapshots: request.extra_snapshots.clone(),
            execution_timeout_seconds: request.execution_timeout_seconds,
            artifacts: request.artifacts.clone(),
            max_log_bytes: parse_bytes(&self.config().limits.max_log_per_job)?,
            max_artifact_bytes: parse_bytes(&self.config().limits.max_artifacts_per_job)?,
            report_retry_seconds: self.config().limits.report_retry_seconds,
            max_memory_stall_seconds: Some(self.config().limits.max_memory_stall_minutes * 60)
                .filter(|seconds| *seconds > 0),
        })
    }

    pub fn runner_snapshot(&self, job: &JobStatus, suffix: &str) -> Result<PathBuf, DevqError> {
        let digest = job
            .request
            .snapshot
            .as_ref()
            .ok_or_else(|| DevqError::new(ErrorCode::NotFound, "this job has no snapshot"))?;
        Ok(self.snapshot_file(digest, suffix))
    }

    pub fn runner_extra_snapshot(
        &self,
        job: &JobStatus,
        name: &str,
        suffix: &str,
    ) -> Result<PathBuf, DevqError> {
        let digest = job
            .request
            .extra_snapshots
            .get(name)
            .ok_or_else(|| DevqError::new(ErrorCode::NotFound, "this job has no such extra snapshot"))?;
        Ok(self.snapshot_file(digest, suffix))
    }

    fn snapshot_file(&self, digest: &str, suffix: &str) -> PathBuf {
        self.config()
            .server
            .blob_dir()
            .join("snapshots")
            .join(format!("{digest}.{suffix}"))
    }

    pub fn runner_logs(&self, job: &JobStatus, chunks: &[LogChunk]) -> Result<LogAck, DevqError> {
        let limit = parse_bytes(&self.config().limits.max_log_per_job)?;
        let most = (limit / 64).max(1024);
        let id = job.attempt.id.to_string();
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let mut last = store::last_log(&tx, &id)?;
        let (mut used, mut truncated): (i64, bool) = tx
            .query_row(
                "SELECT log_bytes, logs_truncated FROM attempts WHERE id = ?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(internal)?;
        for chunk in chunks {
            if chunk.seq <= last {
                continue;
            }
            let bytes = used.saturating_add(int(chunk.data.len() as u64));
            if truncated || bytes > int(limit) || chunk.seq > most {
                truncated = true;
                break;
            }
            if chunk.seq != last + 1 {
                break;
            }
            store::add_log(&tx, self.config().server.blob_dir(), &id, chunk)?;
            (last, used) = (chunk.seq, bytes);
        }
        tx.execute(
            "UPDATE attempts SET log_bytes = ?2, logs_truncated = ?3 WHERE id = ?1",
            params![id, used, truncated],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(job.id);
        let dropped = chunks.last().map_or(0, |c| c.seq);
        Ok(LogAck {
            stored_seq: if truncated { last.max(dropped) } else { last },
        })
    }

    pub(crate) fn artifact_dir(&self, attempt: &str) -> PathBuf {
        self.config().server.blob_dir().join("artifacts").join(attempt)
    }

    /// How many bytes an attempt may still upload.
    pub fn artifact_room(&self, job: &JobStatus) -> Result<u64, DevqError> {
        let limit = parse_bytes(&self.config().limits.max_artifacts_per_job)?;
        let (used, files) = std::fs::read_dir(self.artifact_dir(&job.attempt.id.to_string()))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .fold((0, 0), |(bytes, files), m| (bytes + m.len(), files + 1));
        if files >= MAX_ARTIFACT_FILES {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
                format!("at most {MAX_ARTIFACT_FILES} artifacts per attempt"),
            ));
        }
        Ok(limit.saturating_sub(used))
    }

    /// Takes a finished upload whose bytes were hashed to `digest` as they arrived.
    pub fn runner_artifact(
        &self,
        job: &JobStatus,
        digest: &str,
        upload: &Path,
        size: u64,
    ) -> Result<(), DevqError> {
        let dir = self.artifact_dir(&job.attempt.id.to_string());
        let io = |e: std::io::Error| {
            DevqError::new(ErrorCode::Internal, format!("storing the artifact: {e}"))
        };
        // Under the lock, so two uploads cannot both fit into the same room.
        let _db = lock(&self.db);
        if dir.join(digest).exists() {
            return Ok(());
        }
        if size > self.artifact_room(job)? {
            return Err(DevqError::new(
                ErrorCode::PayloadTooLarge,
                "over limits.max_artifacts_per_job",
            ));
        }
        std::fs::create_dir_all(&dir).map_err(io)?;
        std::fs::rename(upload, dir.join(digest)).map_err(io)
    }

    /// Stores the one final report. Only artifacts whose bytes are here, under a safe name, are
    /// listed; anything else the report claims is noted as not collected.
    pub fn runner_report(&self, job: &JobStatus, report: &FinalReport) -> Result<(), DevqError> {
        if report.job_id != job.id || report.attempt_id != job.attempt.id {
            return Err(DevqError::new(
                ErrorCode::InvalidArgument,
                "the report is about another attempt",
            ));
        }
        if report.artifacts.len() > MAX_ARTIFACT_FILES {
            return Err(DevqError::new(
                ErrorCode::QuotaExceeded,
                format!("at most {MAX_ARTIFACT_FILES} artifacts per attempt"),
            ));
        }
        let id = job.attempt.id.to_string();
        let dir = self.artifact_dir(&id);
        let mut report = report.clone();
        let (mut ids, mut names) = (HashSet::new(), HashSet::new());
        let claimed = report.artifacts.len();
        report.artifacts.retain(|a| {
            is_safe_relative(&a.name)
                && !a.id.is_empty()
                && a.id.len() <= 64
                && a.id.bytes().all(|b| b.is_ascii_alphanumeric())
                && is_digest(&a.sha256)
                && std::fs::metadata(dir.join(&a.sha256)).is_ok_and(|m| m.len() == a.size)
                && ids.insert(a.id.clone())
                && names.insert(a.name.clone())
        });
        if report.artifacts.len() < claimed && report.collection_error.is_none() {
            report.collection_error = Some(format!(
                "{} of the reported artifacts did not arrive whole",
                claimed - report.artifacts.len()
            ));
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        if let Some(before) = store::report(&tx, &id)? {
            return if before == report {
                Ok(())
            } else {
                Err(DevqError::new(
                    ErrorCode::InvalidState,
                    "a different report is already stored",
                ))
            };
        }
        for a in &report.artifacts {
            tx.execute(
                "INSERT INTO artifacts (attempt_id, id, name, size, sha256) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, a.id, a.name, int(a.size), a.sha256],
            )
            .map_err(internal)?;
        }
        let missed = store::last_log(&tx, &id)? < report.last_log_seq;
        tx.execute(
            "UPDATE attempts SET report = ?2, logs_truncated = logs_truncated OR ?3, gone = 0 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(&report).map_err(internal)?,
                report.logs_truncated || missed
            ],
        )
        .map_err(internal)?;
        if let (Some(keep), Some(key)) = (report.keep, &job.request.cache_key) {
            store::note_generation(
                &tx,
                &job.principal,
                job.request.platform.arch.as_str(),
                key,
                keep.generation,
            )?;
            if let Some(node) = &job.attempt.worker_id {
                store::note_cache_bytes(
                    &tx,
                    &job.principal,
                    job.request.platform.arch.as_str(),
                    key,
                    node,
                    keep.bytes,
                )?;
            }
        }
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(job.id);
        self.wake.notify_one();
        Ok(())
    }

    /// What the runner's report, checked against what actually arrived and what the engine saw,
    /// makes of an attempt. No report means no success.
    pub(super) fn reported(
        &self,
        db: &Connection,
        job: &JobStatus,
        seen: Option<&ServiceObservation>,
    ) -> Result<(JobState, JobOutcome), DevqError> {
        let id = job.attempt.id.to_string();
        let engine_code = seen.and_then(|s| s.exit_code);
        let Some(mut report) = store::report(db, &id)? else {
            let mut outcome = ended(
                OutcomeKind::Unknown,
                Some(ErrorCode::RunnerReportMissing),
                "the container ended and its runner sent no report, so the command's result is unknown",
            );
            if let Some(message) = seen.and_then(|s| s.message.as_deref()) {
                outcome.message = Some(format!("no report from the runner: {message}"));
            }
            if seen.and_then(|s| s.oom_killed) == Some(true) {
                outcome.oom = OomEvidence::Proven;
            } else if engine_code == Some(137) {
                outcome.oom = OomEvidence::Suspected;
            }
            return Ok((JobState::OutcomeUnknown, outcome));
        };
        let arrived = store::artifacts(db, &id)?;
        for pattern in job.request.artifacts.iter().filter(|a| a.required) {
            let matches = artifact_matcher(&pattern.glob)?;
            if !arrived.iter().any(|a| matches(&a.name))
                && !report.missing_artifacts.contains(&pattern.glob)
            {
                report.missing_artifacts.push(pattern.glob.clone());
            }
        }
        let mut outcome = report.outcome();
        let killed = report.command_exit_code == Some(137) || report.signal == Some(9);
        if outcome.oom == OomEvidence::None && killed {
            outcome.oom = OomEvidence::Suspected;
        }
        if outcome.outcome == OutcomeKind::Succeeded
            && seen.is_some_and(|s| {
                s.task == TaskState::Failed
                    && s.exit_code
                        != Some(i32::from(
                            busfactory_devq_core::outcome::exit::INFRASTRUCTURE,
                        ))
            })
        {
            outcome.outcome = OutcomeKind::InfrastructureFailed;
            outcome.error_code = Some(ErrorCode::BackendError);
            outcome.message = Some("the runner reported success and its container failed".into());
        }
        let state = match outcome.outcome {
            OutcomeKind::Succeeded => JobState::Succeeded,
            OutcomeKind::CommandFailed => JobState::Failed,
            OutcomeKind::TimedOut => JobState::TimedOut,
            OutcomeKind::Cancelled => JobState::Cancelled,
            _ => JobState::InfrastructureFailed,
        };
        Ok((state, outcome))
    }

    /// Uploads no report listed are nobody's.
    pub(super) fn drop_unlisted_blobs(&self, attempt: &str) -> Result<(), DevqError> {
        let listed: HashSet<String> = store::artifacts(&*self.readers.get()?, attempt)?
            .into_iter()
            .map(|a| a.sha256)
            .collect();
        for file in std::fs::read_dir(self.artifact_dir(attempt))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !file
                .file_name()
                .to_str()
                .is_some_and(|n| listed.contains(n))
            {
                std::fs::remove_file(file.path()).map_err(|e| {
                    DevqError::new(ErrorCode::Internal, format!("removing an upload: {e}"))
                })?;
            }
        }
        Ok(())
    }

    /// The artifacts of the latest attempt.
    pub fn artifacts(&self, who: &Principal, job: JobId) -> Result<ArtifactList, DevqError> {
        let db = self.readers.get()?;
        let record = owned(&db, who, job)?;
        Ok(ArtifactList {
            artifacts: store::artifacts(&db, &record.job.attempt.id.to_string())?,
        })
    }

    /// One artifact of the latest attempt and where its bytes are. The id is looked up, never used
    /// as a path.
    pub fn artifact(
        &self,
        who: &Principal,
        job: JobId,
        artifact: &str,
    ) -> Result<(ArtifactInfo, PathBuf), DevqError> {
        let db = self.readers.get()?;
        let attempt = owned(&db, who, job)?.job.attempt.id.to_string();
        let info = store::artifacts(&db, &attempt)?
            .into_iter()
            .find(|a| a.id == artifact)
            .ok_or_else(|| {
                DevqError::new(
                    ErrorCode::NotFound,
                    format!("job {job} has no artifact {artifact:?}"),
                )
            })?;
        let path = self.artifact_dir(&attempt).join(&info.sha256);
        Ok((info, path))
    }
}
