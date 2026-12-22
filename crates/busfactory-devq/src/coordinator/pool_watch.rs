use busfactory_devq_core::pool_watch::{labels_to_restore, NodeEvent};
use busfactory_devq_core::WorkerInfo;

use super::{lock, Coordinator};

const WATCH_EVERY_MS: u64 = 30_000;
const RESTORE_EVERY_MS: u64 = 60_000;

impl Coordinator {
    pub(super) async fn watch_pool_pass(&self) {
        let now = self.clock.now_ms();
        {
            let mut last = lock(&self.last_watch_ms);
            if last.is_some_and(|at| now.saturating_sub(at) < WATCH_EVERY_MS) {
                return;
            }
            *last = Some(now);
        }
        match self.backend.workers().await {
            Ok(workers) => {
                *lock(&self.seen_workers) = workers.clone();
                self.watch_pool(&workers).await;
            }
            Err(e) => tracing::warn!(error = %e, "could not list the workers to watch them"),
        }
    }

    pub(super) async fn watch_pool(&self, workers: &[WorkerInfo]) {
        let now = self.clock.now_ms();
        let events = lock(&self.node_watch).observe(now, workers);
        for event in events {
            match event {
                NodeEvent::Out { hostname, reasons } => {
                    tracing::warn!(node = %hostname, why = %reasons.join("; "), "a node left the pool");
                }
                NodeEvent::StillOut { hostname, reasons } => {
                    tracing::warn!(node = %hostname, why = %reasons.join("; "), "a node is still out of the pool");
                }
                NodeEvent::Back { hostname } => tracing::info!(node = %hostname, "a node is back in the pool"),
            }
        }
        if !self.config.pool.restore_label {
            return;
        }
        for hostname in labels_to_restore(&self.config.pool.expected_workers, workers) {
            {
                let mut tried = lock(&self.last_restore_ms);
                if tried.get(&hostname).is_some_and(|at| now.saturating_sub(*at) < RESTORE_EVERY_MS) {
                    continue;
                }
                tried.insert(hostname.clone(), now);
            }
            match self.backend.restore_node_label(&hostname).await {
                Ok(()) => tracing::warn!(node = %hostname, label = %self.config.pool.node_label, "put the node label back on an expected node that had lost it"),
                Err(e) => tracing::warn!(node = %hostname, error = %e, "could not put the node label back"),
            }
        }
    }
}
