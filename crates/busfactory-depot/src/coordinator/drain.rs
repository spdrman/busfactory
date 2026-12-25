use std::collections::HashMap;

use busfactory_depot_core::{BusInfo, DepotError, PassengerState};

use super::Coordinator;
use crate::roster::{self, Standing};
use crate::store::{self, Record};

pub(super) const DRAINING: &str = "draining for maintenance";

impl Coordinator {
    pub(super) fn riders_by_bus(&self) -> Result<HashMap<String, usize>, DepotError> {
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let mut riders = HashMap::new();
        for Record { passenger, .. } in store::in_states(&*self.readers.get()?, &outstanding)? {
            if let Some(id) = passenger.trip.bus_id {
                *riders.entry(id).or_insert(0) += 1;
            }
        }
        Ok(riders)
    }

    pub(super) fn with_maintenance(&self, mut buses: Vec<BusInfo>) -> Vec<BusInfo> {
        let held: Vec<String> = self
            .readers
            .get()
            .and_then(|db| roster::all(&db))
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.standing == Standing::Maintenance)
            .map(|m| m.hostname)
            .collect();
        if held.is_empty() {
            return buses;
        }
        let riders = self.riders_by_bus().unwrap_or_default();
        for bus in buses.iter_mut().filter(|bus| {
            held.iter()
                .any(|name| name.eq_ignore_ascii_case(&bus.hostname))
                && !bus
                    .ineligible_reasons
                    .iter()
                    .any(|reason| reason.starts_with("no bus label"))
        }) {
            let riding = riders.get(&bus.id).copied().unwrap_or(0);
            bus.eligible = false;
            bus.ineligible_reasons
                .push(format!("{DRAINING}: {riding} passengers still riding"));
        }
        buses
    }

    pub(super) async fn finish_drains(&self, buses: &[BusInfo]) {
        let riders = self.riders_by_bus().unwrap_or_default();
        for bus in buses.iter().filter(|bus| {
            bus.ineligible_reasons
                .iter()
                .any(|reason| reason.starts_with(DRAINING))
        }) {
            if riders.get(&bus.id).copied().unwrap_or(0) > 0 {
                continue;
            }
            let _labels = self.label_changes.lock().await;
            let key = format!("drain {}", bus.hostname);
            match self.backend.drop_node_label(&bus.hostname).await {
                Ok(()) => {
                    self.settled(&key);
                    tracing::info!(bus = %bus.hostname, "the last passenger has left, the bus is in maintenance");
                    self.audit(
                        "coordinator",
                        "bus_drained",
                        &bus.hostname,
                        serde_json::json!({}),
                    );
                }
                Err(e) if self.news(&key, &e.message) => {
                    tracing::warn!(bus = %bus.hostname, error = %e, "could not take the label off a drained bus yet, trying again every pass")
                }
                Err(_) => {}
            }
        }
    }

    pub(super) async fn riding_on(&self, name: &str) -> usize {
        let Ok(buses) = self.backend.buses().await else {
            return 0;
        };
        let riders = self.riders_by_bus().unwrap_or_default();
        buses
            .iter()
            .filter(|bus| bus.hostname.eq_ignore_ascii_case(name))
            .map(|bus| riders.get(&bus.id).copied().unwrap_or(0))
            .sum()
    }
}
