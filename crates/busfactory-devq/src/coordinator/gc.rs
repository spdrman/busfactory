//! Retention (#417). Only what belongs to an attempt that is over, or was replaced by a retry, and
//! has been so for longer than `limits.retention_days` goes: its output, report and artifacts, and
//! snapshots nothing newer or unfinished uses. Job and attempt records stay. Services are never
//! chosen by age.

use busfactory_devq_core::backend::service_name;
use busfactory_devq_core::{DevqError, ErrorCode, JobId};
use rusqlite::params;

use super::{lock, Coordinator};
use crate::store::{self, int, internal};

fn dir_bytes(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(m) if m.is_dir() => dir_bytes(&entry.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

impl Coordinator {
    fn retention_days_within_ceiling(&self) -> Result<u32, DevqError> {
        let ceiling =
            busfactory_devq_core::resources::parse_bytes(&self.config.cleanup.state_dir_ceiling)?;
        let now = self.clock.now_ms();
        let db = lock(&self.db);
        let mut statement = db
            .prepare("SELECT id, finished_ms, log_bytes FROM attempts WHERE purged = 0 AND finished_ms IS NOT NULL")
            .map_err(internal)?;
        let rows = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let attempts: Vec<(u64, u64)> = rows
            .into_iter()
            .map(|(attempt, finished, logs)| {
                (
                    u64::try_from(finished).unwrap_or(0),
                    u64::try_from(logs).unwrap_or(0) + dir_bytes(&self.artifact_dir(&attempt)),
                )
            })
            .collect();
        let snapshots: Vec<(u64, u64)> = db
            .prepare("SELECT created_ms, bytes FROM snapshots")
            .map_err(internal)?
            .query_map([], |r| {
                Ok((
                    u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
                    u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let entries = crate::cleanup::ceiling_entries(&attempts, &snapshots, now);
        Ok(crate::cleanup::retention_for_ceiling(
            &entries,
            ceiling,
            self.config.limits.retention_days,
        ))
    }

    /// Deletes what has expired and returns the service names of the attempts that were purged.
    pub(super) fn gc(&self) -> Result<Vec<String>, DevqError> {
        let keep_ms = u64::from(self.retention_days_within_ceiling()?) * 86_400_000;
        let Some(cutoff) = self.clock.now_ms().checked_sub(keep_ms) else {
            return Ok(Vec::new());
        };
        let cutoff = int(cutoff);
        let io = |e: std::io::Error| {
            DevqError::new(ErrorCode::Internal, format!("removing expired files: {e}"))
        };
        let db = lock(&self.db);
        let mut statement = db
            .prepare(
                "SELECT a.id, a.job_id, a.number FROM attempts a JOIN jobs j ON j.id = a.job_id
                 WHERE a.purged = 0
                   AND ((a.finished_ms IS NOT NULL AND a.finished_ms < ?1)
                     OR (a.id <> j.attempt_id AND a.updated_ms < ?1))",
            )
            .map_err(internal)?;
        let expired = statement
            .query_map([cutoff], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let mut names = Vec::new();
        for (attempt, job, number) in expired {
            // The files first: if this dies halfway the row still says there is work to do.
            let dir = self.artifact_dir(&attempt);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(io)?;
            }
            let file_dropped =
                store::remove_log_file(self.config.server.blob_dir(), &attempt).map_err(io)?;
            let dropped = db
                .execute("DELETE FROM logs WHERE attempt_id = ?1", [&attempt])
                .map_err(internal)?;
            db.execute("DELETE FROM artifacts WHERE attempt_id = ?1", [&attempt])
                .map_err(internal)?;
            // A reader is told output is gone rather than shown an empty, complete log.
            db.execute(
                "UPDATE attempts SET purged = 1, report = NULL, log_bytes = 0,
                     logs_truncated = logs_truncated OR ?2 WHERE id = ?1",
                params![attempt, file_dropped || dropped > 0],
            )
            .map_err(internal)?;
            names.push(service_name(
                &self.config.pool.name,
                job.parse::<JobId>()?,
                number,
            ));
        }
        let mut statement = db
            .prepare(
                "SELECT s.digest FROM snapshots s WHERE s.created_ms < ?1 AND NOT EXISTS (
                     SELECT 1 FROM jobs j JOIN attempts a ON a.id = j.attempt_id
                     WHERE (json_extract(j.request, '$.snapshot') = s.digest
                            OR s.digest IN (SELECT value FROM json_each(j.request, '$.extra_snapshots')))
                       AND (a.finished_ms IS NULL OR a.finished_ms >= ?1))",
            )
            .map_err(internal)?;
        let unused = statement
            .query_map([cutoff], |r| r.get::<_, String>(0))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let snapshots = self.config.server.blob_dir().join("snapshots");
        for digest in unused {
            db.execute("DELETE FROM snapshots WHERE digest = ?1", [&digest])
                .map_err(internal)?;
            for suffix in ["json", "tar.zst"] {
                match std::fs::remove_file(snapshots.join(format!("{digest}.{suffix}"))) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                    _ => {}
                }
            }
        }
        Ok(names)
    }
}
