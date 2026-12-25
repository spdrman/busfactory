use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::api::LastSweep;
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::TripId;

use super::{lock, Coordinator};
use crate::cleanup::{after_task, reap_stopped, sweep, trim_images, BusDocker, Janitor};
use crate::store;

const SWEEP_EVERY_MS: u64 = 300_000;
const TRIM_EVERY_MS: u64 = 3_600_000;

pub(super) async fn within<T>(
    step: &str,
    limit: Duration,
    running: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, running)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "{step} did not answer within {} ms",
                limit.as_millis()
            ))
        })
}

fn due(last: &mut Option<u64>, now: u64, every: u64) -> bool {
    if last.is_some_and(|at| now.saturating_sub(at) < every) {
        return false;
    }
    *last = Some(now);
    true
}

impl Coordinator {
    pub fn set_janitor(&self, janitor: Janitor) {
        *lock(&self.janitor) = Some(Arc::new(janitor));
        let notes = self
            .readers
            .get()
            .and_then(|db| store::leftover_notes(&db))
            .unwrap_or_default();
        let mut uncleaned = lock(&self.uncleaned);
        for (id, note) in notes {
            let parsed = note
                .strip_prefix("container of ")
                .and_then(|rest| rest.split_once(" still on "))
                .and_then(|(service, rest)| Some((service, rest.split_once(": ")?.0)));
            if let (Some((service, hostname)), Ok(trip)) = (parsed, id.parse::<TripId>()) {
                uncleaned.insert(service.to_owned(), (trip, hostname.to_owned()));
            }
        }
    }

    pub(super) fn bus_of(&self, trip: TripId) -> Option<String> {
        self.readers
            .get()
            .ok()?
            .query_row(
                "SELECT bus_id FROM trips WHERE id = ?1",
                [trip.to_string()],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    fn hostname_of(&self, bus_id: &str) -> Option<String> {
        lock(&self.seen_buses)
            .iter()
            .find(|w| w.id == bus_id)
            .map(|w| w.hostname.clone())
    }

    pub(super) async fn clean_after(&self, service: &str, trip: TripId, bus_id: Option<&str>) {
        let Some(janitor) = lock(&self.janitor).clone() else {
            return;
        };
        let Some(hostname) = bus_id.and_then(|id| self.hostname_of(id)) else {
            return;
        };
        let Some(bus) = janitor.buses.get(&hostname) else {
            return;
        };
        self.clean_bus(service, trip, &hostname, bus.as_ref()).await;
    }

    async fn clean_bus(&self, service: &str, trip: TripId, hostname: &str, bus: &dyn BusDocker) {
        let limit = Duration::from_millis(self.config().limits.docker_call_timeout_ms);
        let done = within("clean up after the task", limit, after_task(bus, service)).await;
        let id = trip.to_string();
        match done {
            Ok(freed) => {
                lock(&self.uncleaned).remove(service);
                let db = lock(&self.db);
                let recorded = store::set_freed(&db, &id, freed.bytes)
                    .and_then(|()| store::set_leftover(&db, &id, None));
                drop(db);
                if let Err(e) = recorded {
                    tracing::warn!(service, error = %e, "could not record the clean-up");
                }
                if freed.bytes > 0 {
                    tracing::info!(service, bus = %hostname, bytes = freed.bytes, removed = ?freed.removed, "cleaned up after a task");
                }
            }
            Err(why) => {
                tracing::warn!(service, bus = %hostname, error = %why, "clean-up after a task did not finish");
                let note = format!("container of {service} still on {hostname}: {why}");
                if let Err(e) = store::set_leftover(&lock(&self.db), &id, Some(&note)) {
                    tracing::warn!(service, error = %e, "could not record the leftover container");
                }
                lock(&self.uncleaned).insert(service.to_owned(), (trip, hostname.to_owned()));
            }
        }
    }

    async fn retry_unfinished_cleanups(&self, janitor: &Janitor) {
        let pending: Vec<(String, TripId, String)> = lock(&self.uncleaned)
            .iter()
            .map(|(service, (trip, hostname))| (service.clone(), *trip, hostname.clone()))
            .collect();
        for (service, trip, hostname) in pending {
            if let Some(bus) = janitor.buses.get(&hostname) {
                self.clean_bus(&service, trip, &hostname, bus.as_ref())
                    .await;
            }
        }
    }

    fn shortfall_of(&self, hostname: &str) -> u64 {
        let limits = &self.config().limits;
        let floor_bytes = parse_bytes(&limits.disk_floor_bytes).unwrap_or(0);
        lock(&self.seen_buses)
            .iter()
            .find(|w| w.hostname == hostname)
            .and_then(|w| w.disk)
            .map_or(0, |disk| {
                disk.shortfall(limits.disk_floor_percent, floor_bytes)
            })
    }

    pub async fn cleanup_pass(&self) {
        let Some(janitor) = lock(&self.janitor).clone() else {
            return;
        };
        let now = self.clock.now_ms();
        if !due(&mut lock(&self.last_cleanup_ms), now, SWEEP_EVERY_MS) {
            return;
        }
        let trim = due(&mut lock(&self.last_trim_ms), now, TRIM_EVERY_MS);
        self.retry_unfinished_cleanups(&janitor).await;
        let mut live = lock(&self.live_services).clone();
        live.extend(lock(&self.holding).keys().cloned());
        let limit = Duration::from_millis(self.config().limits.docker_call_timeout_ms);
        let live = &live;
        let policy = &janitor.policy;
        futures_util::future::join_all(janitor.buses.iter().map(|(hostname, bus)| async move {
            if trim {
                let trimmed = within(
                    "trim the image store",
                    limit,
                    trim_images(bus.as_ref(), policy),
                )
                .await;
                match trimmed {
                    Ok(report) if !report.removed.is_empty() => {
                        tracing::info!(bus = %hostname, freed = report.freed, removed = ?report.removed, "trimmed the image store");
                    }
                    Ok(_) => {}
                    Err(why) => {
                        tracing::warn!(bus = %hostname, error = %why, "could not trim the image store")
                    }
                }
            }
            let reaped = within(
                "look for exited containers",
                limit,
                reap_stopped(bus.as_ref(), live),
            )
            .await;
            match reaped {
                Ok(report) if !report.removed.is_empty() || !report.failed.is_empty() => {
                    tracing::info!(bus = %hostname, freed = report.freed, removed = ?report.removed, failed = ?report.failed, "removed exited containers of finished passengers");
                }
                Ok(_) => {}
                Err(why) => {
                    tracing::warn!(bus = %hostname, error = %why, "could not look for exited containers of finished passengers")
                }
            }
            let shortfall = self.shortfall_of(hostname);
            if shortfall == 0 {
                return;
            }
            let swept = within(
                "sweep the bus below the free-space floor",
                limit,
                sweep(bus.as_ref(), policy, shortfall, live),
            )
            .await;
            if let Ok(report) = &swept {
                lock(&self.last_sweeps).insert(
                    hostname.clone(),
                    LastSweep {
                        bus: hostname.clone(),
                        at_ms: now,
                        shortfall_bytes: shortfall,
                        freed_bytes: report.freed,
                        removed: u32::try_from(report.removed.len()).unwrap_or(u32::MAX),
                    },
                );
            }
            match swept {
                Ok(report) if report.removed.is_empty() && report.failed.is_empty() => {
                    tracing::warn!(bus = %hostname, shortfall, "a bus is below the free-space floor and the fleet has nothing of its own to remove there");
                }
                Ok(report) => {
                    tracing::info!(bus = %hostname, shortfall, freed = report.freed, removed = ?report.removed, failed = ?report.failed, "swept a bus below the free-space floor");
                }
                Err(why) => {
                    tracing::warn!(bus = %hostname, error = %why, "could not sweep a bus below the free-space floor")
                }
            }
        }))
        .await;
    }
}
