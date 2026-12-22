use busfactory_devq_core::pool_watch::{labels_to_restore, NodeEvent};
use busfactory_devq_core::WorkerInfo;

use super::{lock, Coordinator};

const RESTORE_EVERY_MS: u64 = 60_000;

impl Coordinator {
    pub(super) fn expected(&self) -> Vec<String> {
        let removed = crate::nodes::removed(&self.config().server.state_dir);
        let mut names = self.config().pool.expected_workers.clone();
        names.retain(|n| !removed.iter().any(|r| r.eq_ignore_ascii_case(n)));
        names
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
        let state_dir = &self.config().server.state_dir;
        for name in crate::nodes::removed(state_dir) {
            if workers.iter().any(|w| w.hostname.eq_ignore_ascii_case(&name) && w.eligible) {
                if let Err(e) = crate::nodes::set_removed(state_dir, &name, false) {
                    tracing::warn!(node = %name, error = %e, "could not forget a node taken out on purpose");
                }
            }
        }
        if !self.config().pool.restore_label {
            return;
        }
        let config = self.config();
        let (control, rest): (Vec<WorkerInfo>, Vec<WorkerInfo>) = workers.iter().cloned().partition(|w| config.is_control(w));
        for node in control.iter().filter(|w| !w.ineligible_reasons.iter().any(|r| r.starts_with("no node label"))) {
            let hostname = node.hostname.clone();
            {
                let mut tried = lock(&self.last_restore_ms);
                if tried.get(&hostname).is_some_and(|at| now.saturating_sub(*at) < RESTORE_EVERY_MS) {
                    continue;
                }
                tried.insert(hostname.clone(), now);
            }
            match self.backend.drop_node_label(&hostname).await {
                Ok(()) => tracing::warn!(node = %hostname, label = %config.pool.node_label, "took the node label off a control node"),
                Err(e) => tracing::warn!(node = %hostname, error = %e, "could not take the node label off a control node"),
            }
        }
        for hostname in labels_to_restore(&self.expected(), &rest) {
            {
                let mut tried = lock(&self.last_restore_ms);
                if tried.get(&hostname).is_some_and(|at| now.saturating_sub(*at) < RESTORE_EVERY_MS) {
                    continue;
                }
                tried.insert(hostname.clone(), now);
            }
            match self.backend.restore_node_label(&hostname).await {
                Ok(()) => tracing::warn!(node = %hostname, label = %self.config().pool.node_label, "put the node label back on an expected node that had lost it"),
                Err(e) => tracing::warn!(node = %hostname, error = %e, "could not put the node label back"),
            }
        }
    }
}
