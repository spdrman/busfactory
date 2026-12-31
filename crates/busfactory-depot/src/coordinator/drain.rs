use std::collections::HashMap;

use busfactory_depot_core::{BusInfo, DepotError, ErrorCode, PassengerState};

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
        for bus in buses.iter().filter(|bus| {
            bus.ineligible_reasons
                .iter()
                .any(|reason| reason.starts_with(DRAINING))
        }) {
            let _labels = self.label_changes.lock().await;
            let key = format!("drain {}", bus.hostname);
            let looked = self
                .readers
                .get()
                .and_then(|db| roster::all(&db))
                .and_then(|members| Ok((members, self.riders_by_bus()?)));
            let (members, riders) = match looked {
                Ok(looked) => looked,
                Err(e) => {
                    if self.news(&key, &e.message) {
                        tracing::warn!(bus = %bus.hostname, error = %e, "could not tell who rides, so the bus keeps its label");
                    }
                    continue;
                }
            };
            let still_held = members.iter().any(|member| {
                member.standing == Standing::Maintenance
                    && member.hostname.eq_ignore_ascii_case(&bus.hostname)
            });
            if !still_held || riders.get(&bus.id).copied().unwrap_or(0) > 0 {
                continue;
            }
            match self
                .bus_driver(&bus.hostname)
                .gate_bus(&bus.hostname, false)
                .await
            {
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

    pub(super) async fn riding_on(&self, name: &str) -> Result<usize, DepotError> {
        let buses = self.live_buses(Some(name)).await.map_err(|e| {
            DepotError::new(
                ErrorCode::ManagerUnavailable,
                format!("cannot tell who rides on {name}: {}", e.message),
            )
        })?;
        let riders = self.riders_by_bus()?;
        Ok(buses
            .iter()
            .filter(|bus| bus.hostname.eq_ignore_ascii_case(name))
            .map(|bus| riders.get(&bus.id).copied().unwrap_or(0))
            .sum())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use busfactory_depot_core::clock::FakeClock;
    use busfactory_depot_core::config::{DepotConfig, Image};
    use busfactory_depot_core::fake::FakeDriver;
    use busfactory_depot_core::{PassengerRequest, ResourceRequest};

    use super::*;
    use crate::auth::Principal;
    use crate::roster::BusChange;

    fn operator() -> Principal {
        Principal {
            name: "op".into(),
            operator: true,
        }
    }

    fn change(standing: Standing) -> BusChange {
        BusChange {
            standing,
            why: "swap".into(),
            now: false,
        }
    }

    #[tokio::test]
    async fn a_check_in_after_the_bus_list_was_taken_keeps_the_label_765() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(1_000_000));
        let backend = Arc::new(FakeDriver::new(clock.clone()));
        backend.add_bus(
            "w1",
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 << 30,
            },
        );
        let mut config = DepotConfig::default();
        config.server.state_dir = dir.path().join("state");
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let c = Coordinator::open(config, None, backend.clone(), clock).unwrap();
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let alice = Principal {
            name: "alice".into(),
            operator: false,
        };
        let ticket = c.submit(&alice, &request).unwrap().ticket_id;
        c.reconcile().await.unwrap();
        c.reconcile().await.unwrap();
        let riding = c
            .set_bus(&operator(), "w1", &change(Standing::Maintenance))
            .await
            .unwrap();
        assert_eq!(riding, 1);
        c.reconcile().await.unwrap();
        let listed = c.buses().await.buses;
        assert!(listed[0]
            .ineligible_reasons
            .iter()
            .any(|reason| reason.starts_with(DRAINING)));
        backend.finish(
            &busfactory_depot_core::driver::service_name("local", ticket, 1),
            0,
        );
        c.reconcile().await.unwrap();
        c.reconcile().await.unwrap();
        assert_eq!(backend.labels_dropped(), ["w1"]);
        c.set_bus(&operator(), "w1", &change(Standing::In))
            .await
            .unwrap();
        c.finish_drains(&listed).await;
        assert_eq!(backend.labels_dropped(), ["w1"]);
    }
}
