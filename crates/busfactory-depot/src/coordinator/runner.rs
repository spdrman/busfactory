//! The coordinator's end of the runner protocol (#417, see [`busfactory_depot_core::report`]). A passenger's
//! token is good for its own trip only, and everything a runner sends is treated as a claim by
//! an untrusted passenger: bounded while it arrives, digests recomputed, names checked.

use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use busfactory_depot_core::api::{ParcelInfo, ParcelList};
use busfactory_depot_core::driver::{Launch, Observation, SecretMount, TaskState};
use busfactory_depot_core::luggage::is_digest;
use busfactory_depot_core::report::{
    parcel_matcher, FinalReport, LogAck, LogChunk, PassengerManifest, MAX_PARCEL_FILES,
    RUNNER_PATH, TRIP_ENV, URL_ENV,
};
use busfactory_depot_core::request::is_safe_relative;
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{
    DepotError, ErrorCode, OomEvidence, OutcomeKind, PassengerOutcome, PassengerState,
    PassengerStatus, TicketId, TripId,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{ended, lock, owned, Coordinator};
use crate::auth::Principal;
use crate::store::{self, int, internal};

/// The secret that passenger tokens are derived from, made on the first start.
pub(super) fn key(state_dir: &Path) -> Result<Vec<u8>, DepotError> {
    let path = state_dir.join("runner.key");
    let bad = |e: std::io::Error| {
        DepotError::new(ErrorCode::InvalidConfig, format!("{}: {e}", path.display()))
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
        return Err(DepotError::new(
            ErrorCode::InvalidConfig,
            format!("{} is damaged", path.display()),
        ));
    }
    Ok(key)
}

impl Coordinator {
    /// Derived rather than stored, so a create that is repeated after a crash hands out the same
    /// token as the first one did.
    pub(super) fn passenger_token(&self, trip: TripId) -> String {
        let mut hash = Sha256::new();
        hash.update(&self.runner_key);
        hash.update(trip.to_string());
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Turns a service spec into one that starts the runner: the argv and the passenger's environment
    /// travel in the manifest, the token and CA as secrets.
    pub(super) fn for_runner(&self, spec: &mut Launch, url: &str) {
        let trip = spec.trip_id;
        spec.command = vec![RUNNER_PATH.into()];
        spec.env = BTreeMap::from([
            (URL_ENV.to_string(), url.to_string()),
            (TRIP_ENV.to_string(), trip.to_string()),
        ]);
        spec.secrets = vec![SecretMount {
            secret: format!("depot-token-{trip}"),
            target: "depot-token".into(),
            data: Some(self.passenger_token(trip)),
        }];
        if let Some(dir) = &self.config().server.spool_dir {
            let own = dir.join(trip.to_string());
            if let Err(e) = std::fs::create_dir_all(&own).and_then(|()| {
                std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o777))
            }) {
                tracing::warn!(error = %e, dir = %own.display(), "cannot make the passenger's spool directory");
            }
            spec.binds
                .push((own.display().to_string(), "/spool".into()));
            spec.env.insert("DEPOT_SPOOL_DIR".into(), "/spool".into());
        }
        if let Some(ca) = &self.bus_ca {
            spec.secrets.push(SecretMount {
                secret: format!("depot-ca-{trip}"),
                target: "depot-ca".into(),
                data: Some(ca.clone()),
            });
        }
    }

    /// The passenger behind a runner's request. The trip has to be the passenger's current one and not over.
    pub fn runner(
        &self,
        trip: &str,
        authorization: Option<&str>,
    ) -> Result<PassengerStatus, DepotError> {
        let refused = || DepotError::new(ErrorCode::Unauthenticated, "not this trip's token");
        let trip: TripId = trip.parse().map_err(|_| refused())?;
        let token = authorization
            .and_then(|h| h.strip_prefix("Bearer "))
            .ok_or_else(refused)?;
        if !bool::from(
            token
                .trim()
                .as_bytes()
                .ct_eq(self.passenger_token(trip).as_bytes()),
        ) {
            return Err(refused());
        }
        let db = lock(&self.db);
        let passenger: String = db
            .query_row(
                "SELECT ticket_id FROM trips WHERE id = ?1",
                [trip.to_string()],
                |r| r.get(0),
            )
            .map_err(|_| refused())?;
        let passenger = store::passenger(&db, passenger.parse::<TicketId>()?)?
            .ok_or_else(refused)?
            .passenger;
        let past_grace = passenger.state == PassengerState::OutcomeUnknown
            && self.clock.now_ms().saturating_sub(passenger.updated_at_ms)
                >= self
                    .config()
                    .limits
                    .report_grace_seconds
                    .saturating_mul(1000);
        if passenger.trip.id != trip || passenger.state.is_terminal() || past_grace {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                "that trip is over",
            ));
        }
        Ok(passenger)
    }

    pub fn runner_manifest(
        &self,
        passenger: &PassengerStatus,
    ) -> Result<PassengerManifest, DepotError> {
        let request = &passenger.request;
        let (_, cache_env) = self.cache_plan(passenger);
        Ok(PassengerManifest {
            ticket_id: passenger.id,
            trip_id: passenger.trip.id,
            argv: request.argv.clone(),
            cwd: request.cwd.clone(),
            env: request.env.clone().into_iter().chain(cache_env).collect(),
            luggage: request.luggage.clone(),
            extra_luggage: request.extra_luggage.clone(),
            execution_timeout_seconds: request.execution_timeout_seconds,
            parcels: request.parcels.clone(),
            max_log_bytes: parse_bytes(&self.config().limits.max_log_per_passenger)?,
            max_parcel_bytes: parse_bytes(&self.config().limits.max_parcels_per_passenger)?,
            report_retry_seconds: self.config().limits.report_retry_seconds,
            max_memory_stall_seconds: Some(self.config().limits.max_memory_stall_minutes * 60)
                .filter(|seconds| *seconds > 0),
        })
    }

    pub fn runner_luggage(
        &self,
        passenger: &PassengerStatus,
        suffix: &str,
    ) -> Result<PathBuf, DepotError> {
        let digest =
            passenger.request.luggage.as_ref().ok_or_else(|| {
                DepotError::new(ErrorCode::NotFound, "this passenger has no luggage")
            })?;
        Ok(self.luggage_file(digest, suffix))
    }

    pub fn runner_extra_luggage(
        &self,
        passenger: &PassengerStatus,
        name: &str,
        suffix: &str,
    ) -> Result<PathBuf, DepotError> {
        let digest = passenger.request.extra_luggage.get(name).ok_or_else(|| {
            DepotError::new(
                ErrorCode::NotFound,
                "this passenger has no such extra luggage",
            )
        })?;
        Ok(self.luggage_file(digest, suffix))
    }

    fn luggage_file(&self, digest: &str, suffix: &str) -> PathBuf {
        self.config()
            .server
            .blob_dir()
            .join("luggage")
            .join(format!("{digest}.{suffix}"))
    }

    pub fn runner_logs(
        &self,
        passenger: &PassengerStatus,
        chunks: &[LogChunk],
    ) -> Result<LogAck, DepotError> {
        let limit = parse_bytes(&self.config().limits.max_log_per_passenger)?;
        let most = (limit / 64).max(1024);
        let id = passenger.trip.id.to_string();
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let mut last = store::last_log(&tx, &id)?;
        let (mut used, mut truncated): (i64, bool) = tx
            .query_row(
                "SELECT log_bytes, logs_truncated FROM trips WHERE id = ?1",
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
            "UPDATE trips SET log_bytes = ?2, logs_truncated = ?3 WHERE id = ?1",
            params![id, used, truncated],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(passenger.id);
        let dropped = chunks.last().map_or(0, |c| c.seq);
        Ok(LogAck {
            stored_seq: if truncated { last.max(dropped) } else { last },
        })
    }

    pub(crate) fn parcel_dir(&self, trip: &str) -> PathBuf {
        self.config().server.blob_dir().join("parcels").join(trip)
    }

    /// How many bytes a trip may still upload.
    pub fn parcel_room(&self, passenger: &PassengerStatus) -> Result<u64, DepotError> {
        let limit = parse_bytes(&self.config().limits.max_parcels_per_passenger)?;
        let (used, files) = std::fs::read_dir(self.parcel_dir(&passenger.trip.id.to_string()))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .fold((0, 0), |(bytes, files), m| (bytes + m.len(), files + 1));
        if files >= MAX_PARCEL_FILES {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                format!("at most {MAX_PARCEL_FILES} parcels per trip"),
            ));
        }
        Ok(limit.saturating_sub(used))
    }

    /// Takes a finished upload whose bytes were hashed to `digest` as they arrived.
    pub fn runner_parcel(
        &self,
        passenger: &PassengerStatus,
        digest: &str,
        upload: &Path,
        size: u64,
    ) -> Result<(), DepotError> {
        let dir = self.parcel_dir(&passenger.trip.id.to_string());
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("storing the parcel: {e}"))
        };
        // Under the lock, so two uploads cannot both fit into the same room.
        let _db = lock(&self.db);
        if dir.join(digest).exists() {
            return Ok(());
        }
        if size > self.parcel_room(passenger)? {
            return Err(DepotError::new(
                ErrorCode::PayloadTooLarge,
                "over limits.max_parcels_per_passenger",
            ));
        }
        std::fs::create_dir_all(&dir).map_err(io)?;
        std::fs::rename(upload, dir.join(digest)).map_err(io)
    }

    /// Stores the one final report. Only parcels whose bytes are here, under a safe name, are
    /// listed; anything else the report claims is noted as not collected.
    pub fn runner_report(
        &self,
        passenger: &PassengerStatus,
        report: &FinalReport,
    ) -> Result<(), DepotError> {
        if report.ticket_id != passenger.id || report.trip_id != passenger.trip.id {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "the report is about another trip",
            ));
        }
        if report.parcels.len() > MAX_PARCEL_FILES {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                format!("at most {MAX_PARCEL_FILES} parcels per trip"),
            ));
        }
        let id = passenger.trip.id.to_string();
        let dir = self.parcel_dir(&id);
        let mut report = report.clone();
        let (mut ids, mut names) = (HashSet::new(), HashSet::new());
        let claimed = report.parcels.len();
        report.parcels.retain(|a| {
            is_safe_relative(&a.name)
                && !a.id.is_empty()
                && a.id.len() <= 64
                && a.id.bytes().all(|b| b.is_ascii_alphanumeric())
                && is_digest(&a.sha256)
                && std::fs::metadata(dir.join(&a.sha256)).is_ok_and(|m| m.len() == a.size)
                && ids.insert(a.id.clone())
                && names.insert(a.name.clone())
        });
        report.parcel_counts.retain_mut(|count| {
            let Some(asked) = passenger
                .request
                .parcels
                .iter()
                .find(|a| a.glob == count.glob)
            else {
                return false;
            };
            count.kept = parcel_matcher(&asked.glob).map_or(0, |matches| {
                report.parcels.iter().filter(|a| matches(&a.name)).count() as u64
            });
            true
        });
        if report.parcels.len() < claimed && report.collection_error.is_none() {
            report.collection_error = Some(format!(
                "{} of the reported parcels did not arrive whole",
                claimed - report.parcels.len()
            ));
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        if let Some(before) = store::report(&tx, &id)? {
            return if before == report {
                Ok(())
            } else {
                Err(DepotError::new(
                    ErrorCode::InvalidState,
                    "a different report is already stored",
                ))
            };
        }
        for a in &report.parcels {
            tx.execute(
                "INSERT INTO parcels (trip_id, id, name, size, sha256) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, a.id, a.name, int(a.size), a.sha256],
            )
            .map_err(internal)?;
        }
        let missed = store::last_log(&tx, &id)? < report.last_log_seq;
        tx.execute(
            "UPDATE trips SET report = ?2, logs_truncated = logs_truncated OR ?3, gone = 0 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(&report).map_err(internal)?,
                report.logs_truncated || missed
            ],
        )
        .map_err(internal)?;
        if let (Some(keep), Some(key)) = (report.keep, &passenger.request.cache_key) {
            store::note_generation(
                &tx,
                &passenger.principal,
                passenger.request.platform.arch.as_str(),
                key,
                keep.generation,
            )?;
            if let Some(bus) = &passenger.trip.bus_id {
                store::note_cache_bytes(
                    &tx,
                    &passenger.principal,
                    passenger.request.platform.arch.as_str(),
                    key,
                    bus,
                    keep.bytes,
                )?;
            }
        }
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(passenger.id);
        self.wake.notify_one();
        Ok(())
    }

    /// What the runner's report, checked against what actually arrived and what the engine saw,
    /// makes of a trip. No report means no success.
    pub(super) fn reported(
        &self,
        db: &Connection,
        passenger: &PassengerStatus,
        seen: Option<&Observation>,
    ) -> Result<(PassengerState, PassengerOutcome), DepotError> {
        let id = passenger.trip.id.to_string();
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
            return Ok((PassengerState::OutcomeUnknown, outcome));
        };
        let arrived = store::parcels(db, &id)?;
        for pattern in passenger.request.parcels.iter().filter(|a| a.required) {
            let matches = parcel_matcher(&pattern.glob)?;
            if !arrived.iter().any(|a| matches(&a.name))
                && !report.missing_parcels.contains(&pattern.glob)
            {
                report.missing_parcels.push(pattern.glob.clone());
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
                            busfactory_depot_core::outcome::exit::INFRASTRUCTURE,
                        ))
            })
        {
            outcome.outcome = OutcomeKind::InfrastructureFailed;
            outcome.error_code = Some(ErrorCode::BackendError);
            outcome.message = Some("the runner reported success and its container failed".into());
        }
        let state = match outcome.outcome {
            OutcomeKind::Succeeded => PassengerState::Succeeded,
            OutcomeKind::CommandFailed => PassengerState::Failed,
            OutcomeKind::TimedOut => PassengerState::TimedOut,
            OutcomeKind::Cancelled => PassengerState::Cancelled,
            _ => PassengerState::InfrastructureFailed,
        };
        Ok((state, outcome))
    }

    pub(super) fn drop_unlisted_blobs(&self, trip: &str) -> Result<(), DepotError> {
        let listed: HashSet<String> = store::parcels(&*self.readers.get()?, trip)?
            .into_iter()
            .map(|a| a.sha256)
            .collect();
        for file in std::fs::read_dir(self.parcel_dir(trip))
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
                    DepotError::new(ErrorCode::Internal, format!("removing an upload: {e}"))
                })?;
            }
        }
        Ok(())
    }

    pub fn parcels(&self, who: &Principal, passenger: TicketId) -> Result<ParcelList, DepotError> {
        let db = self.readers.get()?;
        let trip = owned(&db, who, passenger)?.passenger.trip.id.to_string();
        Ok(ParcelList {
            parcels: store::parcels(&db, &trip)?,
            counts: store::report(&db, &trip)?.map_or_else(Vec::new, |r| r.parcel_counts),
        })
    }

    pub fn parcel(
        &self,
        who: &Principal,
        passenger: TicketId,
        parcel: &str,
    ) -> Result<(ParcelInfo, PathBuf), DepotError> {
        let db = self.readers.get()?;
        let trip = owned(&db, who, passenger)?.passenger.trip.id.to_string();
        let info = store::parcels(&db, &trip)?
            .into_iter()
            .find(|a| a.id == parcel)
            .ok_or_else(|| {
                DepotError::new(
                    ErrorCode::NotFound,
                    format!("passenger {passenger} has no parcel {parcel:?}"),
                )
            })?;
        let path = self.parcel_dir(&trip).join(&info.sha256);
        Ok((info, path))
    }
}
