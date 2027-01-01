use std::collections::{BTreeMap, HashMap};

use busfactory_depot_core::api::{BusUse, FleetStatus, GoneBus, Spread};
use busfactory_depot_core::{
    Arch, Availability, BusInfo, DepotError, PassengerState, Platform, ResourceRequest,
};
use rusqlite::{params, OptionalExtension};

use super::{lock, Coordinator};
use crate::audit;
use crate::store::{int, internal};

const DAY_MS: u64 = 86_400_000;
const HOUR_MS: u64 = 3_600_000;

fn state_name(a: Availability) -> &'static str {
    match a {
        Availability::Ready => "ready",
        Availability::Draining => "draining",
        Availability::Down => "down",
        Availability::Unknown => "unknown",
    }
}

pub(super) fn spread(mut values: Vec<u64>) -> Spread {
    values.sort_unstable();
    let n = values.len();
    if n == 0 {
        return Spread::default();
    }
    let at = |percent: usize| busfactory_depot_core::stats::percentile(&values, percent);
    Spread {
        count: u32::try_from(n).unwrap_or(u32::MAX),
        p50: at(50),
        p95: at(95),
    }
}

fn ms(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl Coordinator {
    pub(super) fn observe_buses(&self, buses: &[BusInfo], now: u64) -> Result<(), DepotError> {
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let known: HashMap<String, bool> = {
            let mut statement = tx.prepare("SELECT id, gone FROM buses").map_err(internal)?;
            let rows = statement
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))
                .map_err(internal)?;
            rows.collect::<Result<_, _>>().map_err(internal)?
        };
        for w in buses {
            match known.get(&w.id) {
                None => tracing::warn!(bus = %w.id, hostname = %w.hostname, "bus joined the fleet"),
                Some(true) => {
                    tracing::warn!(bus = %w.id, hostname = %w.hostname, "bus returned to the swarm");
                }
                Some(false) => {}
            }
            tx.execute(
                "INSERT INTO buses (id, hostname, arch, first_seen_ms, last_seen_ms, last_state, eligible, nano_cpus, memory_bytes, gone)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, 0)
                 ON CONFLICT (id) DO UPDATE SET hostname = ?2, arch = ?3, last_seen_ms = ?4,
                    last_state = ?5, eligible = ?6, nano_cpus = ?7, memory_bytes = ?8, gone = 0",
                params![
                    w.id,
                    w.hostname,
                    match w.platform.arch {
                        Arch::Amd64 => "amd64",
                        Arch::Arm64 => "arm64",
                    },
                    int(now),
                    state_name(w.availability),
                    w.eligible,
                    int(w.total.nano_cpus),
                    int(w.total.memory_bytes),
                ],
            )
            .map_err(internal)?;
        }
        for (id, gone) in &known {
            if !gone && !buses.iter().any(|w| &w.id == id) {
                let hostname: String = tx
                    .query_row("SELECT hostname FROM buses WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })
                    .map_err(internal)?;
                tracing::warn!(bus = %id, hostname = %hostname, "bus left the swarm");
                tx.execute("UPDATE buses SET gone = 1 WHERE id = ?1", [id])
                    .map_err(internal)?;
            }
        }
        for w in buses {
            let newcomer = !known.contains_key(&w.id);
            let old: Option<(String, i64)> = tx
                .query_row(
                    "SELECT id, last_seen_ms FROM buses
                     WHERE gone = 1 AND hostname = ?1 AND id != ?2
                       AND (?3 OR (last_state IN ('down', 'unknown')
                            AND (SELECT first_seen_ms FROM buses WHERE id = ?2)
                                BETWEEN first_seen_ms AND last_seen_ms))
                     ORDER BY last_seen_ms DESC LIMIT 1",
                    params![w.hostname, w.id, newcomer],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            if let Some((old_id, last_seen_ms)) = old {
                tracing::warn!(bus = %w.id, hostname = %w.hostname, old = %old_id, "bus rejoined");
                tx.execute("DELETE FROM buses WHERE id = ?1", [&old_id])
                    .map_err(internal)?;
                audit::record(
                    &tx,
                    now,
                    "coordinator",
                    "bus_rejoined",
                    &w.hostname,
                    serde_json::json!({
                        "old_id": old_id,
                        "new_id": w.id,
                        "last_seen_ms": last_seen_ms,
                    }),
                )?;
            }
        }
        tx.commit().map_err(internal)
    }

    pub(super) fn bus_summary(
        &self,
        buses: &[BusInfo],
        now: u64,
    ) -> Result<(Vec<GoneBus>, ResourceRequest, ResourceRequest), DepotError> {
        let since = int(now.saturating_sub(DAY_MS));
        let current = buses
            .iter()
            .filter(|w| w.eligible && w.availability == Availability::Ready)
            .fold(ResourceRequest::default(), |sum, w| ResourceRequest {
                nano_cpus: sum.nano_cpus + w.total.nano_cpus,
                memory_bytes: sum.memory_bytes + w.total.memory_bytes,
            });
        let db = self.readers.get()?;
        let mut statement = db
            .prepare(
                "SELECT id, hostname, arch, last_seen_ms, last_state, nano_cpus, memory_bytes
                 FROM buses WHERE gone = 1 AND last_seen_ms >= ?1 ORDER BY last_seen_ms",
            )
            .map_err(internal)?;
        let gone = statement
            .query_map([since], |r| {
                Ok(GoneBus {
                    id: r.get(0)?,
                    hostname: r.get(1)?,
                    platform: Platform {
                        arch: if r.get::<_, String>(2)? == "arm64" {
                            Arch::Arm64
                        } else {
                            Arch::Amd64
                        },
                    },
                    last_seen_ms: ms(r.get(3)?),
                    last_state: match r.get::<_, String>(4)?.as_str() {
                        "ready" => Availability::Ready,
                        "draining" => Availability::Draining,
                        "down" => Availability::Down,
                        _ => Availability::Unknown,
                    },
                    total: ResourceRequest {
                        nano_cpus: ms(r.get(5)?),
                        memory_bytes: ms(r.get(6)?),
                    },
                })
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let (cpus, memory): (i64, i64) = db
            .query_row(
                "SELECT COALESCE(SUM(nano_cpus), 0), COALESCE(SUM(memory_bytes), 0)
                 FROM buses WHERE eligible = 1 AND last_seen_ms >= ?1",
                [since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(internal)?;
        Ok((
            gone,
            current,
            ResourceRequest {
                nano_cpus: ms(cpus),
                memory_bytes: ms(memory),
            },
        ))
    }

    pub(super) fn measure(&self, now: u64) -> Result<FleetStatus, DepotError> {
        let hour = now.saturating_sub(HOUR_MS);
        let day = now.saturating_sub(DAY_MS);
        let db = self.readers.get()?;
        let unsettled: Vec<&str> = PassengerState::ALL
            .into_iter()
            .filter(|s| !s.is_settled())
            .map(PassengerState::as_str)
            .collect();
        let marks = vec!["?"; unsettled.len()].join(",");
        let mut queue = BTreeMap::new();
        {
            let mut statement = db
                .prepare(&format!(
                    "SELECT a.state, COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                     WHERE a.gone = 0 AND a.state IN ({marks}) GROUP BY a.state"
                ))
                .map_err(internal)?;
            let rows = statement
                .query_map(rusqlite::params_from_iter(unsettled), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
                })
                .map_err(internal)?;
            for row in rows {
                let (state, n) = row.map_err(internal)?;
                queue.insert(state, n);
            }
        }
        let oldest: Option<i64> = db
            .query_row(
                "SELECT MIN(a.created_ms) FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.gone = 0 AND a.state IN ('staging', 'queued', 'submitted', 'pending_capacity')",
                [],
                |r| r.get(0),
            )
            .map_err(internal)?;
        let pairs = |sql: &str| -> Result<Vec<(u64, u64)>, DepotError> {
            let mut statement = db.prepare(sql).map_err(internal)?;
            let rows = statement
                .query_map([int(day)], |r| Ok((ms(r.get(0)?), ms(r.get(1)?))))
                .map_err(internal)?;
            rows.collect::<Result<_, _>>().map_err(internal)
        };
        let waits = pairs(
            "SELECT a.started_ms - a.created_ms, a.started_ms FROM trips a
             WHERE a.started_ms IS NOT NULL AND a.started_ms >= ?1",
        )?;
        let runs = pairs(
            "SELECT a.finished_ms - a.started_ms, a.finished_ms FROM trips a
             WHERE a.started_ms IS NOT NULL AND a.finished_ms IS NOT NULL AND a.finished_ms >= ?1",
        )?;
        let within = |all: &[(u64, u64)], from: u64| {
            spread(
                all.iter()
                    .filter(|(_, at)| *at >= from)
                    .map(|(v, _)| *v)
                    .collect(),
            )
        };
        let cancelled: u32 = db
            .query_row(
                "SELECT COUNT(*) FROM trips WHERE state = 'cancelled' AND started_ms IS NULL AND updated_ms >= ?1",
                [int(day)],
                |r| r.get(0),
            )
            .map_err(internal)?;
        let peaks = {
            let mut statement = db
                .prepare(
                    "SELECT json_extract(a.report, '$.peak_memory_bytes'),
                            json_extract(j.request, '$.resources.memory_bytes')
                     FROM trips a JOIN passengers j ON j.id = a.ticket_id
                     WHERE a.report IS NOT NULL AND a.finished_ms >= ?1",
                )
                .map_err(internal)?;
            let rows = statement
                .query_map([int(day)], |r| {
                    Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?))
                })
                .map_err(internal)?;
            let mut percents = Vec::new();
            for row in rows {
                if let (Some(peak), Some(reserved)) = row.map_err(internal)? {
                    if reserved > 0 {
                        percents.push(ms(peak).saturating_mul(100) / ms(reserved));
                    }
                }
            }
            percents
        };
        Ok(FleetStatus {
            observed_at_ms: now,
            queue,
            oldest_pending_age_ms: oldest.map(|created| now.saturating_sub(ms(created))),
            queue_wait_ms_hour: within(&waits, hour),
            queue_wait_ms_day: within(&waits, day),
            run_time_ms_hour: within(&runs, hour),
            run_time_ms_day: within(&runs, day),
            cancelled_before_start_day: cancelled,
            memory_peak_percent_of_reserved_day: spread(peaks),
            ..FleetStatus::default()
        })
    }
}

pub(super) fn bus_use(w: &BusInfo) -> BusUse {
    let binds_first = w.reserved.and_then(|r| {
        if r.nano_cpus == 0 && r.memory_bytes == 0 {
            return None;
        }
        let cpu_heavier = u128::from(r.nano_cpus) * u128::from(w.total.memory_bytes)
            >= u128::from(r.memory_bytes) * u128::from(w.total.nano_cpus);
        Some(if cpu_heavier { "cpu" } else { "memory" }.to_string())
    });
    BusUse {
        id: w.id.clone(),
        hostname: w.hostname.clone(),
        capacity: w.total,
        reserved: w.reserved,
        binds_first,
        driver: w.driver.clone(),
    }
}
