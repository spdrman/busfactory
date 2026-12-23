use busfactory_devq_core::pool_watch::{labels_to_restore, NodeEvent};
use busfactory_devq_core::{Availability, WorkerInfo};

use super::{lock, Coordinator};
use crate::roster::{self, Standing};

const RESTORE_EVERY_MS: u64 = 60_000;

impl Coordinator {
    pub(super) fn expected(&self) -> Vec<String> {
        match self.readers.get().and_then(|db| roster::all(&db)) {
            Ok(members) => members
                .into_iter()
                .filter(|m| m.standing == Standing::In)
                .map(|m| m.hostname)
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "could not read the roster, using pool.expected_workers");
                self.config().pool.expected_workers.clone()
            }
        }
    }

    pub(super) async fn watch_pool(&self, workers: &[WorkerInfo]) {
        let now = self.clock.now_ms();
        let events = lock(&self.node_watch).observe(now, workers);
        for event in events {
            match event {
                NodeEvent::Out { hostname, reasons } => {
                    tracing::warn!(node = %hostname, why = %reasons.join("; "), "a node left the pool");
                    self.audit("coordinator", "node_out", &hostname, serde_json::json!({ "why": reasons }));
                }
                NodeEvent::StillOut { hostname, reasons } => {
                    tracing::warn!(node = %hostname, why = %reasons.join("; "), "a node is still out of the pool");
                }
                NodeEvent::Back { hostname } => {
                    tracing::info!(node = %hostname, "a node is back in the pool");
                    self.audit("coordinator", "node_back", &hostname, serde_json::json!({}));
                }
            }
        }
        if let Some(host) = workers.iter().find(|w| w.hosts_coordinator) {
            if !self.host_named.swap(true, std::sync::atomic::Ordering::Relaxed) {
                if let Err(e) = crate::audit::set_start_host(&lock(&self.db), &host.hostname) {
                    tracing::warn!(error = %e, "could not name the node in the start entry");
                }
            }
        }
        let held_out: Vec<String> = self.readers.get().and_then(|db| roster::all(&db))
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.standing != Standing::In)
            .map(|m| m.hostname)
            .collect();
        let config = self.config();
        self.backend.set_node_roles(config.node_roles().collect());
        let (control, rest): (Vec<WorkerInfo>, Vec<WorkerInfo>) = workers.iter().cloned().partition(|w| config.is_control(w));
        let mut drifting: Vec<(String, bool, bool)> = labels_to_restore(&self.expected(), &rest)
            .into_iter()
            .map(|hostname| (hostname, true, false))
            .collect();
        drifting.extend(
            rest.iter()
                .filter(|w| w.eligible && w.availability == Availability::Ready)
                .filter(|w| held_out.iter().any(|name| name.eq_ignore_ascii_case(&w.hostname)))
                .map(|w| (w.hostname.clone(), false, false)),
        );
        drifting.extend(
            control
                .iter()
                .filter(|w| w.availability == Availability::Ready)
                .filter(|w| !w.ineligible_reasons.iter().any(|r| r.starts_with("no node label")))
                .map(|w| (w.hostname.clone(), false, true)),
        );
        lock(&self.drift_since).retain(|hostname, _| drifting.iter().any(|(name, _, _)| name == hostname));
        let grace_ms = self.config().pool.label_drift_grace_seconds.saturating_mul(1000);
        for (hostname, lost, is_control) in drifting {
            let (first, new) = {
                let mut since = lock(&self.drift_since);
                let new = !since.contains_key(&hostname);
                (*since.entry(hostname.clone()).or_insert(now), new)
            };
            let command = if is_control {
                format!("{hostname} is a control node, so the label is dropped; give it role = \"worker\" together with server.reserve to run jobs there")
            } else if lost {
                format!("busfactory --devq node maintain {hostname} --why <reason> to leave it out, or busfactory --devq node add {hostname} to put the label back")
            } else {
                format!("busfactory --devq node add {hostname} to keep it in the pool, otherwise the label is dropped")
            };
            if new {
                self.audit(
                    "coordinator",
                    "label_drift",
                    &hostname,
                    serde_json::json!({ "lost": lost, "control": is_control, "command": command, "grace_seconds": self.config().pool.label_drift_grace_seconds }),
                );
            }
            let due = |key: String| {
                let mut tried = lock(&self.last_restore_ms);
                if tried.get(&key).is_some_and(|at| now.saturating_sub(*at) < RESTORE_EVERY_MS) {
                    return false;
                }
                tried.insert(key, now);
                true
            };
            if due(format!("drift:{hostname}")) {
                tracing::warn!(node = %hostname, label = %self.config().pool.node_label, lost, "the node label changed without a roster change: {command}");
            }
            if !self.config().pool.restore_label || now.saturating_sub(first) < grace_ms || !due(hostname.clone()) {
                continue;
            }
            let (applied, kind) = if lost {
                (self.backend.restore_node_label(&hostname).await, "label_restore")
            } else {
                (self.backend.drop_node_label(&hostname).await, "label_drop")
            };
            match applied {
                Ok(()) => {
                    tracing::warn!(node = %hostname, label = %self.config().pool.node_label, kind, "put the node label back in line with the roster");
                    self.audit("coordinator", kind, &hostname, serde_json::json!({ "label": self.config().pool.node_label }));
                }
                Err(e) => tracing::warn!(node = %hostname, error = %e, kind, "could not change the node label"),
            }
        }
    }
}
