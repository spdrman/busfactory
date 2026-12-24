use busfactory_depot_core::api::Reapable;
use busfactory_depot_core::backend::{service_name, LABEL_ATTEMPT, LABEL_MANAGED, LABEL_POOL};
use busfactory_depot_core::config::ReapMode;
use busfactory_depot_core::{AttemptId, JobId};

use super::cleaning::NODE_CALL_TIMEOUT;
use super::{lock, Coordinator};
use crate::cleanup::Exited;

const REAP_EVERY_MS: u64 = 300_000;
const SERVICE_LABEL: &str = "depot.service";

#[derive(Default)]
pub(super) struct Reaping {
    last_ms: Option<u64>,
    found: Vec<Reapable>,
}

impl Reaping {
    pub(super) fn found(&self) -> Vec<Reapable> {
        self.found.clone()
    }
}

impl Coordinator {
    pub(super) async fn reap_loop(&self) {
        loop {
            self.reap_pass().await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    }

    pub async fn reap_pass(&self) {
        let config = self.config();
        let now = self.clock.now_ms();
        {
            let mut state = lock(&self.reaping);
            if config.cleanup.reap == ReapMode::Off {
                state.found.clear();
                return;
            }
            if state
                .last_ms
                .is_some_and(|at| now.saturating_sub(at) < REAP_EVERY_MS)
            {
                return;
            }
            state.last_ms = Some(now);
        }
        let min_age_ms = config.cleanup.reap_min_age_minutes.saturating_mul(60_000);
        let mut found = Vec::new();
        for hostname in self.engine_hostnames() {
            let Some(node) = self.engine_for(&hostname) else {
                continue;
            };
            let listed = tokio::time::timeout(NODE_CALL_TIMEOUT, node.exited())
                .await
                .unwrap_or_else(|_| Err("the node did not answer in time".to_owned()));
            let exited = match listed {
                Ok(exited) => exited,
                Err(why) => {
                    tracing::warn!(node = %hostname, error = %why, "could not look for exited containers to reap");
                    continue;
                }
            };
            for container in exited {
                let Some(attempt) = self
                    .reapable_attempt(&container, &config.pool.name, min_age_ms, now)
                    .await
                else {
                    continue;
                };
                let item = Reapable {
                    node: hostname.clone(),
                    id: container.id.clone(),
                    name: container.name.clone(),
                    attempt: attempt.to_string(),
                    bytes: container.bytes,
                };
                if self.config().cleanup.reap != ReapMode::On {
                    found.push(item);
                    continue;
                }
                let removed =
                    tokio::time::timeout(NODE_CALL_TIMEOUT, node.remove_container(&container.id))
                        .await
                        .unwrap_or_else(|_| Err("the node did not answer in time".to_owned()));
                match removed {
                    Ok(()) => {
                        tracing::info!(node = %hostname, container = %item.name, attempt = %item.attempt, bytes = item.bytes, "reaped an exited container");
                        self.audit(
                            "coordinator",
                            "reaped",
                            &item.name,
                            serde_json::json!({ "node": item.node, "name": item.name, "attempt": item.attempt, "bytes": item.bytes }),
                        );
                    }
                    Err(why) => {
                        tracing::warn!(node = %hostname, container = %item.name, error = %why, "could not reap an exited container");
                        found.push(item);
                    }
                }
            }
        }
        lock(&self.reaping).found = found;
    }

    async fn reapable_attempt(
        &self,
        container: &Exited,
        pool: &str,
        min_age_ms: u64,
        now: u64,
    ) -> Option<AttemptId> {
        let label = |key: &str| container.labels.get(key).map(String::as_str);
        if label(LABEL_MANAGED) != Some("true") || label(LABEL_POOL) != Some(pool) {
            return None;
        }
        let attempt: AttemptId = label(LABEL_ATTEMPT)?.parse().ok()?;
        let service = label(SERVICE_LABEL)?;
        let (job, number, finished_ms): (String, u32, i64) = self
            .readers
            .get()
            .ok()?
            .query_row(
                "SELECT job_id, number, finished_ms FROM attempts
                 WHERE id = ?1 AND finished_ms IS NOT NULL",
                [attempt.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok()?;
        if service != service_name(pool, job.parse::<JobId>().ok()?, number) {
            return None;
        }
        let ended_ms = container.created_ms.max(u64::try_from(finished_ms).ok()?);
        if now.saturating_sub(ended_ms) < min_age_ms {
            return None;
        }
        match self.backend.inspect(service).await {
            Ok(None) => Some(attempt),
            _ => None,
        }
    }
}
