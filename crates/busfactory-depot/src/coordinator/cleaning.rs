use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::api::LastSweep;
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::AttemptId;

use super::{lock, Coordinator};
use crate::cleanup::{after_task, reap_stopped, sweep, trim_images, Janitor, NodeDocker};
use crate::store;

const SWEEP_EVERY_MS: u64 = 300_000;
const TRIM_EVERY_MS: u64 = 3_600_000;
pub(super) const NODE_CALL_TIMEOUT: Duration = Duration::from_secs(120);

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
        let notes = self.readers.get().and_then(|db| store::leftover_notes(&db)).unwrap_or_default();
        let mut uncleaned = lock(&self.uncleaned);
        for (id, note) in notes {
            let parsed = note
                .strip_prefix("container of ")
                .and_then(|rest| rest.split_once(" still on "))
                .and_then(|(service, rest)| Some((service, rest.split_once(": ")?.0)));
            if let (Some((service, hostname)), Ok(attempt)) = (parsed, id.parse::<AttemptId>()) {
                uncleaned.insert(service.to_owned(), (attempt, hostname.to_owned()));
            }
        }
    }

    pub(super) fn worker_of(&self, attempt: AttemptId) -> Option<String> {
        self.readers.get().ok()?
            .query_row("SELECT worker_id FROM attempts WHERE id = ?1", [attempt.to_string()], |r| r.get(0))
            .ok()
            .flatten()
    }

    fn hostname_of(&self, worker_id: &str) -> Option<String> {
        lock(&self.seen_workers).iter().find(|w| w.id == worker_id).map(|w| w.hostname.clone())
    }

    pub(super) async fn clean_after(&self, service: &str, attempt: AttemptId, worker_id: Option<&str>) {
        let Some(janitor) = lock(&self.janitor).clone() else { return };
        let Some(hostname) = worker_id.and_then(|id| self.hostname_of(id)) else { return };
        let Some(node) = janitor.nodes.get(&hostname) else { return };
        self.clean_node(service, attempt, &hostname, node.as_ref()).await;
    }

    async fn clean_node(&self, service: &str, attempt: AttemptId, hostname: &str, node: &dyn NodeDocker) {
        let done = tokio::time::timeout(NODE_CALL_TIMEOUT, after_task(node, service)).await;
        let id = attempt.to_string();
        match done.unwrap_or_else(|_| Err("the node did not answer in time".to_owned())) {
            Ok(freed) => {
                lock(&self.uncleaned).remove(service);
                let db = lock(&self.db);
                let recorded = store::set_freed(&db, &id, freed.bytes).and_then(|()| store::set_leftover(&db, &id, None));
                drop(db);
                if let Err(e) = recorded {
                    tracing::warn!(service, error = %e, "could not record the clean-up");
                }
                if freed.bytes > 0 {
                    tracing::info!(service, node = %hostname, bytes = freed.bytes, removed = ?freed.removed, "cleaned up after a task");
                }
            }
            Err(why) => {
                tracing::warn!(service, node = %hostname, error = %why, "clean-up after a task did not finish");
                let note = format!("container of {service} still on {hostname}: {why}");
                if let Err(e) = store::set_leftover(&lock(&self.db), &id, Some(&note)) {
                    tracing::warn!(service, error = %e, "could not record the leftover container");
                }
                lock(&self.uncleaned).insert(service.to_owned(), (attempt, hostname.to_owned()));
            }
        }
    }

    async fn retry_unfinished_cleanups(&self, janitor: &Janitor) {
        let pending: Vec<(String, AttemptId, String)> =
            lock(&self.uncleaned).iter().map(|(service, (attempt, hostname))| (service.clone(), *attempt, hostname.clone())).collect();
        for (service, attempt, hostname) in pending {
            if let Some(node) = janitor.nodes.get(&hostname) {
                self.clean_node(&service, attempt, &hostname, node.as_ref()).await;
            }
        }
    }

    fn shortfall_of(&self, hostname: &str) -> u64 {
        let limits = &self.config().limits;
        let floor_bytes = parse_bytes(&limits.disk_floor_bytes).unwrap_or(0);
        lock(&self.seen_workers)
            .iter()
            .find(|w| w.hostname == hostname)
            .and_then(|w| w.disk)
            .map_or(0, |disk| disk.shortfall(limits.disk_floor_percent, floor_bytes))
    }

    pub async fn cleanup_pass(&self) {
        let Some(janitor) = lock(&self.janitor).clone() else { return };
        let now = self.clock.now_ms();
        if !due(&mut lock(&self.last_cleanup_ms), now, SWEEP_EVERY_MS) {
            return;
        }
        let trim = due(&mut lock(&self.last_trim_ms), now, TRIM_EVERY_MS);
        self.retry_unfinished_cleanups(&janitor).await;
        let mut live = lock(&self.live_services).clone();
        live.extend(lock(&self.holding).keys().cloned());
        for (hostname, node) in &janitor.nodes {
            if trim {
                let trimmed = tokio::time::timeout(NODE_CALL_TIMEOUT, trim_images(node.as_ref(), &janitor.policy)).await;
                match trimmed.unwrap_or_else(|_| Err("the node did not answer in time".to_owned())) {
                    Ok(report) if !report.removed.is_empty() => {
                        tracing::info!(node = %hostname, freed = report.freed, removed = ?report.removed, "trimmed the image store");
                    }
                    Ok(_) => {}
                    Err(why) => tracing::warn!(node = %hostname, error = %why, "could not trim the image store"),
                }
            }
            let reaped = tokio::time::timeout(NODE_CALL_TIMEOUT, reap_stopped(node.as_ref(), &live)).await;
            match reaped.unwrap_or_else(|_| Err("the node did not answer in time".to_owned())) {
                Ok(report) if !report.removed.is_empty() || !report.failed.is_empty() => {
                    tracing::info!(node = %hostname, freed = report.freed, removed = ?report.removed, failed = ?report.failed, "removed exited containers of finished jobs");
                }
                Ok(_) => {}
                Err(why) => tracing::warn!(node = %hostname, error = %why, "could not look for exited containers of finished jobs"),
            }
            let shortfall = self.shortfall_of(hostname);
            if shortfall == 0 {
                continue;
            }
            let swept = tokio::time::timeout(NODE_CALL_TIMEOUT, sweep(node.as_ref(), &janitor.policy, shortfall, &live)).await;
            let swept = swept.unwrap_or_else(|_| Err("the node did not answer in time".to_owned()));
            if let Ok(report) = &swept {
                lock(&self.last_sweeps).insert(
                    hostname.clone(),
                    LastSweep {
                        node: hostname.clone(),
                        at_ms: now,
                        shortfall_bytes: shortfall,
                        freed_bytes: report.freed,
                        removed: u32::try_from(report.removed.len()).unwrap_or(u32::MAX),
                    },
                );
            }
            match swept {
                Ok(report) if report.removed.is_empty() && report.failed.is_empty() => {
                    tracing::warn!(node = %hostname, shortfall, "a node is below the free-space floor and the pool has nothing of its own to remove there");
                }
                Ok(report) => {
                    tracing::info!(node = %hostname, shortfall, freed = report.freed, removed = ?report.removed, failed = ?report.failed, "swept a node below the free-space floor");
                }
                Err(why) => tracing::warn!(node = %hostname, error = %why, "could not sweep a node below the free-space floor"),
            }
        }
    }
}
