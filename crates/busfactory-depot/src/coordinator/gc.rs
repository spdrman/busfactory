//! Retention (#417). Only what belongs to a trip that is over, or was replaced by a retry, and
//! has been so for longer than `limits.retention_days` goes: its output, report and parcels, and
//! luggage nothing newer or unfinished uses. Passenger and trip records stay. Services are never
//! chosen by age.

use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::{DepotError, ErrorCode, TicketId};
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
    fn retention_days_within_ceiling(&self) -> Result<u32, DepotError> {
        let ceiling = busfactory_depot_core::resources::parse_bytes(
            &self.config().cleanup.state_dir_ceiling,
        )?;
        let now = self.clock.now_ms();
        let db = lock(&self.db);
        let mut statement = db
            .prepare("SELECT id, finished_ms, log_bytes FROM trips WHERE purged = 0 AND finished_ms IS NOT NULL")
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
        let trips: Vec<(u64, u64)> = rows
            .into_iter()
            .map(|(trip, finished, logs)| {
                (
                    u64::try_from(finished).unwrap_or(0),
                    u64::try_from(logs).unwrap_or(0) + dir_bytes(&self.parcel_dir(&trip)),
                )
            })
            .collect();
        let luggage: Vec<(u64, u64)> = db
            .prepare("SELECT created_ms, bytes FROM luggage")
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
        let entries = crate::cleanup::ceiling_entries(&trips, &luggage, now);
        Ok(crate::cleanup::retention_for_ceiling(
            &entries,
            ceiling,
            self.config().limits.retention_days,
        ))
    }

    /// Deletes what has expired and returns the service names of the trips that were purged.
    pub(super) fn gc(&self) -> Result<Vec<String>, DepotError> {
        let keep_ms = u64::from(self.retention_days_within_ceiling()?) * 86_400_000;
        let Some(cutoff) = self.clock.now_ms().checked_sub(keep_ms) else {
            return Ok(Vec::new());
        };
        let cutoff = int(cutoff);
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("removing expired files: {e}"))
        };
        let db = lock(&self.db);
        let mut statement = db
            .prepare(
                "SELECT a.id, a.ticket_id, a.number FROM trips a JOIN passengers j ON j.id = a.ticket_id
                 WHERE a.purged = 0
                   AND ((a.finished_ms IS NOT NULL AND a.finished_ms < ?1)
                     OR (a.id <> j.trip_id AND a.updated_ms < ?1))",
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
        for (trip, passenger, number) in expired {
            // The files first: if this dies halfway the row still says there is work to do.
            let dir = self.parcel_dir(&trip);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(io)?;
            }
            let file_dropped =
                store::remove_log_file(self.config().server.blob_dir(), &trip).map_err(io)?;
            let dropped = db
                .execute("DELETE FROM logs WHERE trip_id = ?1", [&trip])
                .map_err(internal)?;
            db.execute("DELETE FROM parcels WHERE trip_id = ?1", [&trip])
                .map_err(internal)?;
            // A reader is told output is gone rather than shown an empty, complete log.
            db.execute(
                "UPDATE trips SET purged = 1, report = NULL, log_bytes = 0,
                     logs_truncated = logs_truncated OR ?2 WHERE id = ?1",
                params![trip, file_dropped || dropped > 0],
            )
            .map_err(internal)?;
            names.push(service_name(
                &self.config().fleet.name,
                passenger.parse::<TicketId>()?,
                number,
            ));
        }
        let mut statement = db
            .prepare(
                "SELECT s.digest FROM luggage s WHERE s.created_ms < ?1 AND NOT EXISTS (
                     SELECT 1 FROM passengers j JOIN trips a ON a.id = j.trip_id
                     WHERE (json_extract(j.request, '$.luggage') = s.digest
                            OR s.digest IN (SELECT value FROM json_each(j.request, '$.extra_luggage')))
                       AND (a.finished_ms IS NULL OR a.finished_ms >= ?1))",
            )
            .map_err(internal)?;
        let unused = statement
            .query_map([cutoff], |r| r.get::<_, String>(0))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let luggage = self.config().server.blob_dir().join("luggage");
        for digest in unused {
            db.execute("DELETE FROM luggage WHERE digest = ?1", [&digest])
                .map_err(internal)?;
            for suffix in ["json", "tar.zst"] {
                match std::fs::remove_file(luggage.join(format!("{digest}.{suffix}"))) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                    _ => {}
                }
            }
        }
        Ok(names)
    }
}
