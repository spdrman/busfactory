use std::collections::HashMap;

use busfactory_depot_core::api::StateVolume;
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{DepotError, ErrorCode, TicketId};
use rusqlite::{params, Connection, OptionalExtension};

use super::{lock, Coordinator};
use crate::store::{self, int, internal};

const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
const MIN_RESULT_AGE_MS: u64 = DAY_MS;
const MIN_LUGGAGE_IDLE_MS: u64 = HOUR_MS;
const UPLOADS_SETTLED_MS: u64 = HOUR_MS;
const PURGED_BY_AGE: i64 = 2;
const PURGED_BY_CEILING: i64 = 3;

struct StoredResult {
    trip: String,
    passenger: String,
    number: u32,
    over_ms: Option<u64>,
    bytes: u64,
}

struct StoredLuggage {
    digest: String,
    used_ms: u64,
    bytes: u64,
    in_use: bool,
    deduped: bool,
}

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

fn unsigned(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl Coordinator {
    fn stored_results(&self, db: &Connection, now: u64) -> Result<Vec<StoredResult>, DepotError> {
        let mut known_bytes = lock(&self.settled_parcel_bytes);
        let mut settled_bytes = HashMap::new();
        let mut statement = db
            .prepare(
                "SELECT a.id, a.ticket_id, a.number, a.log_bytes,
                        COALESCE(a.finished_ms, CASE WHEN a.id <> j.trip_id THEN a.updated_ms END) AS over_ms
                 FROM trips a JOIN passengers j ON j.id = a.ticket_id
                 WHERE a.purged = 0 ORDER BY over_ms, a.id",
            )
            .map_err(internal)?;
        let rows = statement
            .query_map([], |r| {
                let trip: String = r.get(0)?;
                let over_ms = r.get::<_, Option<i64>>(4)?.map(unsigned);
                let parcel_bytes = known_bytes
                    .get(&trip)
                    .copied()
                    .unwrap_or_else(|| dir_bytes(&self.parcel_dir(&trip)));
                if over_ms.is_some_and(|at| at + UPLOADS_SETTLED_MS <= now) {
                    settled_bytes.insert(trip.clone(), parcel_bytes);
                }
                Ok(StoredResult {
                    bytes: unsigned(r.get(3)?) + parcel_bytes,
                    trip,
                    passenger: r.get(1)?,
                    number: r.get(2)?,
                    over_ms,
                })
            })
            .map_err(internal)?;
        let results = rows.collect::<Result<_, _>>().map_err(internal)?;
        *known_bytes = settled_bytes;
        Ok(results)
    }

    pub(super) fn gc(&self) -> Result<Vec<String>, DepotError> {
        let config = self.config();
        let configured_ceiling = parse_bytes(&config.cleanup.state_dir_ceiling)?;
        let now = self.clock.now_ms();
        let expiry = now.saturating_sub(u64::from(config.limits.retention_days) * DAY_MS);
        let db = lock(&self.db);

        let (expired_results, results): (Vec<_>, Vec<_>) = self
            .stored_results(&db, now)?
            .into_iter()
            .partition(|r| r.over_ms.is_some_and(|at| at < expiry));
        let (mut doomed_luggage, luggage): (Vec<_>, Vec<_>) = stored_luggage(&db, expiry)?
            .into_iter()
            .partition(|l| !l.in_use && l.used_ms < expiry);
        let mut doomed_results: Vec<(StoredResult, i64)> = expired_results
            .into_iter()
            .map(|r| (r, PURGED_BY_AGE))
            .collect();

        let objects_held = db
            .query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM luggage_objects",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(unsigned)
            .map_err(internal)?;
        let mut held = results.iter().map(|r| r.bytes).sum::<u64>()
            + luggage.iter().map(|l| l.bytes).sum::<u64>()
            + objects_held;
        let limits = &config.limits;
        let measured = |path: &std::path::Path| {
            crate::commands::disk_figures(path).map(|(free, total)| {
                let floor = limits
                    .floor_bytes(total)
                    .max((u128::from(total) * u128::from(limits.disk_floor_percent) / 100) as u64);
                (free, total, floor)
            })
        };
        let blob_volume = measured(config.server.blob_dir());
        let ceiling = blob_volume.map_or(configured_ceiling, |(free, _, floor)| {
            configured_ceiling.min((held + free).saturating_sub(floor))
        });
        let volume = [measured(&config.server.state_dir), blob_volume]
            .into_iter()
            .flatten()
            .min_by_key(|(free, _, floor)| i128::from(*free) - i128::from(*floor))
            .map(|(free, total, floor)| StateVolume {
                free_bytes: free,
                total_bytes: total,
                floor_bytes: floor,
                ceiling_bytes: ceiling,
                configured_ceiling_bytes: configured_ceiling,
                below_floor: free < floor,
            });
        let over_now = held > ceiling;
        let target = ceiling / 10 * 9;
        let started_ms = db
            .query_row(
                "SELECT at_ms FROM audit WHERE kind = 'start' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(internal)?
            .map_or(0, unsigned);
        let in_grace = now < started_ms + HOUR_MS / 2;
        let (mut luggage_kept, mut results_kept, mut freeable) = (0, 0, 0);
        for item in luggage {
            if over_now
                && held > target
                && !item.in_use
                && item.used_ms + MIN_LUGGAGE_IDLE_MS <= now
            {
                let alone: u64 = if item.deduped {
                    self.held_refs(&db, &item.digest)
                        .iter()
                        .filter_map(|sha256| {
                            db.query_row(
                                "SELECT bytes FROM luggage_objects WHERE sha256 = ?1 AND refs <= 1",
                                [sha256],
                                |r| r.get::<_, i64>(0),
                            )
                            .ok()
                        })
                        .map(unsigned)
                        .sum()
                } else {
                    0
                };
                held = held.saturating_sub(item.bytes + alone);
                doomed_luggage.push(item);
            } else {
                luggage_kept += item.bytes;
                if !item.in_use {
                    freeable += item.bytes;
                }
            }
        }
        for result in results {
            let is_old_enough = result
                .over_ms
                .is_some_and(|at| at + MIN_RESULT_AGE_MS <= now);
            if over_now && !in_grace && held > target && is_old_enough && result.bytes > 0 {
                held -= result.bytes;
                doomed_results.push((result, PURGED_BY_CEILING));
            } else {
                results_kept += result.bytes;
                if result.over_ms.is_some() {
                    freeable += result.bytes;
                }
            }
        }

        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("removing expired files: {e}"))
        };
        let blobs = config.server.blob_dir();
        let mut names = Vec::new();
        let (mut luggage_gone, mut bytes_gone) = (0, 0);
        let mut delete = || -> Result<(), DepotError> {
            for item in &doomed_luggage {
                if item.deduped {
                    self.release_objects(&db, &item.digest)?;
                } else {
                    db.execute("DELETE FROM luggage WHERE digest = ?1", [&item.digest])
                        .map_err(internal)?;
                    db.execute(
                        "DELETE FROM luggage_owners WHERE digest = ?1",
                        [&item.digest],
                    )
                    .map_err(internal)?;
                }
                for suffix in ["json", "tar.zst"] {
                    let file = blobs
                        .join("luggage")
                        .join(format!("{}.{suffix}", item.digest));
                    match std::fs::remove_file(file) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                        _ => {}
                    }
                }
                luggage_gone += 1;
                bytes_gone += item.bytes;
            }
            self.sweep_unnamed_objects(&db, now.saturating_sub(HOUR_MS))?;
            for (result, limit) in &doomed_results {
                let trip = &result.trip;
                let dir = self.parcel_dir(trip);
                if dir.exists() {
                    std::fs::remove_dir_all(&dir).map_err(io)?;
                }
                let file_dropped = store::remove_log_file(blobs, trip).map_err(io)?;
                let dropped = db
                    .execute("DELETE FROM logs WHERE trip_id = ?1", [trip])
                    .map_err(internal)?;
                db.execute("DELETE FROM parcels WHERE trip_id = ?1", [trip])
                    .map_err(internal)?;
                db.execute(
                    "UPDATE trips SET purged = ?3, report = NULL, log_bytes = 0,
                         logs_truncated = logs_truncated OR ?2 WHERE id = ?1",
                    params![trip, file_dropped || dropped > 0, limit],
                )
                .map_err(internal)?;
                bytes_gone += result.bytes;
                names.push(service_name(
                    &config.fleet.name,
                    result.passenger.parse::<TicketId>()?,
                    result.number,
                ));
            }
            Ok(())
        };
        let deleted = delete();
        if luggage_gone > 0 || !names.is_empty() {
            tracing::info!(
                results = names.len(),
                luggage = luggage_gone,
                bytes = bytes_gone,
                ceiling,
                "the cleanup deleted from the state directory"
            );
        }
        deleted?;

        let size = |bytes: u64| {
            if bytes >= 1 << 30 {
                format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
            } else {
                format!("{bytes} bytes")
            }
        };
        let floor_binds = ceiling < configured_ceiling;
        let over = (held > ceiling).then(|| {
            format!(
                "output, parcels and luggage take {}, over {}, and the cleanup {}: luggage {}, parcels and logs {}, {} of that can be freed as it ages (results past 24 hours, luggage idle for an hour), the rest is unfinished",
                size(held),
                if floor_binds {
                    format!(
                        "the ceiling in force, {}, which the free-space floor of the state volume holds below cleanup.state_dir_ceiling = {}",
                        size(ceiling),
                        config.cleanup.state_dir_ceiling
                    )
                } else {
                    format!("cleanup.state_dir_ceiling = {}", config.cleanup.state_dir_ceiling)
                },
                if in_grace {
                    "deletes no result in the first 30 minutes after a start"
                } else {
                    "can take no more"
                },
                size(luggage_kept + objects_held),
                size(results_kept),
                size(freeable)
            )
        });
        if let Some(why) = &over {
            let mut told = lock(&self.warned);
            let due = told
                .get("state-ceiling-breakdown")
                .and_then(|at| at.parse::<u64>().ok())
                .is_none_or(|at| now >= at + HOUR_MS);
            if due {
                tracing::warn!("{why}");
                told.insert("state-ceiling-breakdown".into(), now.to_string());
            }
        }
        if let Some(volume) = volume
            .as_ref()
            .filter(|v| v.below_floor || floor_binds || super::near_floor(v))
        {
            let mut told = lock(&self.warned);
            let due = told
                .get("state-volume-floor")
                .and_then(|at| at.parse::<u64>().ok())
                .is_none_or(|at| now >= at + HOUR_MS);
            if due {
                let near = super::near_floor(volume);
                tracing::warn!(
                    "{}{}",
                    volume.describe(),
                    if near {
                        "; the free space is under 1.5 times the floor"
                    } else {
                        ""
                    }
                );
                told.insert("state-volume-floor".into(), now.to_string());
            }
        }
        *lock(&self.state_volume) = volume;
        *lock(&self.over_ceiling) = over;
        Ok(names)
    }

    pub(super) fn purged_by(
        &self,
        db: &Connection,
        trip: &str,
    ) -> Result<Option<String>, DepotError> {
        let config = self.config();
        let age = format!("limits.retention_days = {}", config.limits.retention_days);
        let ceiling = format!(
            "cleanup.state_dir_ceiling = {}",
            config.cleanup.state_dir_ceiling
        );
        let limit: i64 = db
            .query_row("SELECT purged FROM trips WHERE id = ?1", [trip], |r| {
                r.get(0)
            })
            .map_err(internal)?;
        Ok(match limit {
            0 => None,
            PURGED_BY_AGE => Some(age),
            PURGED_BY_CEILING => Some(ceiling),
            _ => Some(format!("{age} or {ceiling}")),
        })
    }
}

fn stored_luggage(db: &Connection, expiry: u64) -> Result<Vec<StoredLuggage>, DepotError> {
    let mut statement = db
        .prepare(
            "WITH recent AS (
                 SELECT j.request, COALESCE(a.finished_ms, a.updated_ms) AS used_ms,
                        a.finished_ms IS NULL AS unfinished
                 FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.finished_ms IS NULL OR a.finished_ms >= ?1
             ), uses AS (
                 SELECT json_extract(request, '$.luggage') AS digest, used_ms, unfinished FROM recent
                 UNION ALL
                 SELECT extra.value, used_ms, unfinished
                 FROM recent, json_each(recent.request, '$.extra_luggage') AS extra
             ), last AS (
                 SELECT digest, MAX(used_ms) AS used_ms, MAX(unfinished) AS unfinished
                 FROM uses WHERE digest IS NOT NULL GROUP BY digest
             )
             SELECT s.digest, s.bytes, MAX(s.created_ms, COALESCE(last.used_ms, 0)) AS last_ms,
                    COALESCE(last.unfinished, 0),
                    EXISTS (SELECT 1 FROM luggage_object_refs x WHERE x.digest = s.digest)
             FROM luggage s LEFT JOIN last ON last.digest = s.digest
             ORDER BY last_ms, s.digest",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([int(expiry)], |r| {
            Ok(StoredLuggage {
                digest: r.get(0)?,
                bytes: unsigned(r.get(1)?),
                used_ms: unsigned(r.get(2)?),
                in_use: r.get(3)?,
                deduped: r.get(4)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}
