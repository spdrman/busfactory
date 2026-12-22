use std::sync::Arc;
use std::time::Duration;

use busfactory_devq_core::api::LastSweep;
use busfactory_devq_core::resources::parse_bytes;
use busfactory_devq_core::AttemptId;

use super::{lock, Coordinator};
use crate::cleanup::{after_task, sweep, trim_images, Janitor};
use crate::store;

const SWEEP_EVERY_MS: u64 = 300_000;
const TRIM_EVERY_MS: u64 = 3_600_000;
const NODE_CALL_TIMEOUT: Duration = Duration::from_secs(120);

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
    }

    pub(super) fn worker_of(&self, attempt: AttemptId) -> Option<String> {
        lock(&self.db)
            .query_row(
                "SELECT worker_id FROM attempts WHERE id = ?1",
                [attempt.to_string()],
                |r| r.get(0),
            )
            .ok()
            .flatten()
    }

    fn hostname_of(&self, worker_id: &str) -> Option<String> {
        lock(&self.seen_workers)
            .iter()
            .find(|w| w.id == worker_id)
            .map(|w| w.hostname.clone())
    }

    pub(super) async fn clean_after(
        &self,
        service: &str,
        attempt: AttemptId,
        worker_id: Option<&str>,
    ) {
        let Some(janitor) = lock(&self.janitor).clone() else {
            return;
        };
        let Some(hostname) = worker_id.and_then(|id| self.hostname_of(id)) else {
            return;
        };
        let Some(node) = janitor.nodes.get(&hostname) else {
            return;
        };
        let done =
            tokio::time::timeout(NODE_CALL_TIMEOUT, after_task(node.as_ref(), service)).await;
        match done.unwrap_or_else(|_| Err("the node did not answer in time".to_owned())) {
            Ok(freed) => {
                if let Err(e) = store::set_freed(&lock(&self.db), &attempt.to_string(), freed.bytes)
                {
                    tracing::warn!(service, error = %e, "could not record the bytes freed");
                }
                if freed.bytes > 0 {
                    tracing::info!(service, node = %hostname, bytes = freed.bytes, removed = ?freed.removed, "cleaned up after a task");
                }
            }
            Err(why) => {
                tracing::warn!(service, node = %hostname, error = %why, "clean-up after a task did not finish")
            }
        }
    }

    fn shortfall_of(&self, hostname: &str) -> u64 {
        let limits = &self.config.limits;
        let floor_bytes = parse_bytes(&limits.disk_floor_bytes).unwrap_or(0);
        lock(&self.seen_workers)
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
        for (hostname, node) in &janitor.nodes {
            if trim {
                let trimmed = tokio::time::timeout(
                    NODE_CALL_TIMEOUT,
                    trim_images(node.as_ref(), &janitor.policy),
                )
                .await;
                match trimmed.unwrap_or_else(|_| Err("the node did not answer in time".to_owned()))
                {
                    Ok(report) if !report.removed.is_empty() => {
                        tracing::info!(node = %hostname, freed = report.freed, removed = ?report.removed, "trimmed the image store");
                    }
                    Ok(_) => {}
                    Err(why) => {
                        tracing::warn!(node = %hostname, error = %why, "could not trim the image store")
                    }
                }
            }
            let shortfall = self.shortfall_of(hostname);
            if shortfall == 0 {
                continue;
            }
            let live = lock(&self.live_services).clone();
            let swept = tokio::time::timeout(
                NODE_CALL_TIMEOUT,
                sweep(node.as_ref(), &janitor.policy, shortfall, &live),
            )
            .await;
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
                Err(why) => {
                    tracing::warn!(node = %hostname, error = %why, "could not sweep a node below the free-space floor")
                }
            }
        }
    }
}
