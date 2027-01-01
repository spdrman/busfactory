use busfactory_depot_core::fleet_watch::{labels_to_restore, BusEvent};
use busfactory_depot_core::{Availability, BusInfo};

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
                tracing::warn!(error = %e, "could not read the roster, using fleet.expected_buses");
                self.config().fleet.expected_buses.clone()
            }
        }
    }

    pub(super) fn holding_later(&self) -> Vec<(String, Standing)> {
        match self.readers.get().and_then(|db| roster::all(&db)) {
            Ok(members) => members
                .into_iter()
                .filter(|m| m.standing != Standing::Out)
                .map(|m| (m.hostname, m.standing))
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "could not read the roster, using fleet.expected_buses");
                self.config()
                    .fleet
                    .expected_buses
                    .iter()
                    .map(|name| (name.clone(), Standing::In))
                    .collect()
            }
        }
    }

    pub(super) async fn watch_fleet(&self, buses: &[BusInfo]) {
        let now = self.clock.now_ms();
        let events = {
            let mut watch = lock(&self.bus_watch);
            watch.quiet_coordinator_bus = !self.config().fleet.manager_takes_passengers;
            watch.observe(now, buses)
        };
        for event in events {
            match event {
                BusEvent::Out { hostname, reasons } => {
                    tracing::warn!(bus = %hostname, why = %reasons.join("; "), "a bus left the fleet");
                    self.audit(
                        "coordinator",
                        "bus_out",
                        &hostname,
                        serde_json::json!({ "why": reasons }),
                    );
                }
                BusEvent::OutByDesign { hostname, reasons } => {
                    tracing::info!(bus = %hostname, why = %reasons.join("; "), "a bus is out of the fleet by design");
                    self.audit(
                        "coordinator",
                        "bus_out",
                        &hostname,
                        serde_json::json!({ "why": reasons }),
                    );
                }
                BusEvent::StillOut { hostname, reasons } => {
                    tracing::warn!(bus = %hostname, why = %reasons.join("; "), "a bus is still out of the fleet");
                }
                BusEvent::Back { hostname } => {
                    tracing::info!(bus = %hostname, "a bus is back in the fleet");
                    self.audit("coordinator", "bus_back", &hostname, serde_json::json!({}));
                }
            }
        }
        if let Some(host) = buses.iter().find(|w| w.hosts_coordinator) {
            if !self
                .host_named
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                if let Err(e) = crate::audit::set_start_host(&lock(&self.db), &host.hostname) {
                    tracing::warn!(error = %e, "could not name the bus in the start entry");
                }
            }
        }
        let held_out: Vec<String> = self
            .readers
            .get()
            .and_then(|db| roster::all(&db))
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.standing != Standing::In)
            .map(|m| m.hostname)
            .collect();
        let config = self.config();
        for driver in self.drivers.values() {
            driver.set_bus_roles(config.bus_roles().collect());
        }
        let (control, rest): (Vec<BusInfo>, Vec<BusInfo>) =
            buses.iter().cloned().partition(|w| config.is_control(w));
        let mut drifting: Vec<(String, bool, bool)> = labels_to_restore(&self.expected(), &rest)
            .into_iter()
            .map(|hostname| (hostname, true, false))
            .collect();
        drifting.extend(
            rest.iter()
                .filter(|w| w.eligible && w.availability == Availability::Ready)
                .filter(|w| {
                    held_out
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&w.hostname))
                })
                .map(|w| (w.hostname.clone(), false, false)),
        );
        drifting.extend(
            control
                .iter()
                .filter(|w| w.availability == Availability::Ready)
                .filter(|w| {
                    !w.ineligible_reasons
                        .iter()
                        .any(|r| r.starts_with("no bus label"))
                })
                .map(|w| (w.hostname.clone(), false, true)),
        );
        lock(&self.drift_since)
            .retain(|hostname, _| drifting.iter().any(|(name, _, _)| name == hostname));
        let grace_ms = self
            .config()
            .fleet
            .label_drift_grace_seconds
            .saturating_mul(1000);
        for (hostname, lost, is_control) in drifting {
            let (first, new) = {
                let mut since = lock(&self.drift_since);
                let new = !since.contains_key(&hostname);
                (*since.entry(hostname.clone()).or_insert(now), new)
            };
            let command = if is_control {
                format!("{hostname} is a control bus, so the label is dropped; give it role = \"bus\" together with server.reserve to run passengers there")
            } else if lost {
                format!("busfactory depot yard maintain {hostname} --why <reason> to leave it out, or busfactory depot bus check-in {hostname} to put the label back")
            } else {
                format!("busfactory depot bus check-in {hostname} to keep it in the fleet, otherwise the label is dropped")
            };
            if new {
                self.audit(
                    "coordinator",
                    "label_drift",
                    &hostname,
                    serde_json::json!({ "lost": lost, "control": is_control, "command": command, "grace_seconds": self.config().fleet.label_drift_grace_seconds }),
                );
            }
            let due = |key: String| {
                let mut tried = lock(&self.last_restore_ms);
                if tried
                    .get(&key)
                    .is_some_and(|at| now.saturating_sub(*at) < RESTORE_EVERY_MS)
                {
                    return false;
                }
                tried.insert(key, now);
                true
            };
            if due(format!("drift:{hostname}")) {
                tracing::warn!(bus = %hostname, label = %self.config().fleet.node_label, lost, "the bus label changed without a roster change: {command}");
            }
            if !self.config().fleet.restore_label
                || now.saturating_sub(first) < grace_ms
                || !due(hostname.clone())
            {
                continue;
            }
            let (applied, kind) = if lost {
                (
                    self.bus_driver(&hostname).gate_bus(&hostname, true).await,
                    "label_restore",
                )
            } else {
                (
                    self.bus_driver(&hostname).gate_bus(&hostname, false).await,
                    "label_drop",
                )
            };
            match applied {
                Ok(()) => {
                    tracing::warn!(bus = %hostname, label = %self.config().fleet.node_label, kind, "put the bus label back in line with the roster");
                    self.audit(
                        "coordinator",
                        kind,
                        &hostname,
                        serde_json::json!({ "label": self.config().fleet.node_label }),
                    );
                }
                Err(e) => {
                    tracing::warn!(bus = %hostname, error = %e, kind, "could not change the bus label")
                }
            }
        }
    }
}
