use busfactory_depot_core::api::Reapable;
use busfactory_depot_core::config::ReapMode;
use busfactory_depot_core::driver::{service_name, LABEL_FLEET, LABEL_MANAGED, LABEL_TRIP};
use busfactory_depot_core::{TicketId, TripId};

use super::cleaning::{within, ReadLimit, BUS_CALL_TIMEOUT};
use super::{lock, Coordinator};
use crate::cleanup::{BusDocker, Exited};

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
        let reads = std::time::Duration::from_millis(config.limits.docker_call_timeout_ms);
        let mut found = Vec::new();
        for hostname in self.engine_hostnames() {
            let Some(bus) = self.engine_for(&hostname) else {
                continue;
            };
            let listed = ReadLimit {
                bus: bus.as_ref(),
                limit: reads,
            }
            .exited()
            .await;
            let exited = match listed {
                Ok(exited) => exited,
                Err(why) => {
                    tracing::warn!(bus = %hostname, error = %why, "could not look for exited containers to reap");
                    continue;
                }
            };
            for container in exited {
                let Some(trip) = self
                    .reapable_trip(&container, &config.fleet.name, min_age_ms, now)
                    .await
                else {
                    continue;
                };
                let item = Reapable {
                    bus: hostname.clone(),
                    id: container.id.clone(),
                    name: container.name.clone(),
                    trip: trip.to_string(),
                    bytes: container.bytes,
                };
                if self.config().cleanup.reap != ReapMode::On {
                    found.push(item);
                    continue;
                }
                let removed = within(
                    "remove an exited container",
                    BUS_CALL_TIMEOUT,
                    bus.remove_container(&container.id),
                )
                .await;
                match removed {
                    Ok(()) => {
                        tracing::info!(bus = %hostname, container = %item.name, trip = %item.trip, bytes = item.bytes, "reaped an exited container");
                        self.audit(
                            "coordinator",
                            "reaped",
                            &item.name,
                            serde_json::json!({ "bus": item.bus, "name": item.name, "trip": item.trip, "bytes": item.bytes }),
                        );
                    }
                    Err(why) => {
                        tracing::warn!(bus = %hostname, container = %item.name, error = %why, "could not reap an exited container");
                        found.push(item);
                    }
                }
            }
        }
        lock(&self.reaping).found = found;
    }

    async fn reapable_trip(
        &self,
        container: &Exited,
        fleet: &str,
        min_age_ms: u64,
        now: u64,
    ) -> Option<TripId> {
        let label = |key: &str| container.labels.get(key).map(String::as_str);
        if label(LABEL_MANAGED) != Some("true") || label(LABEL_FLEET) != Some(fleet) {
            return None;
        }
        let trip: TripId = label(LABEL_TRIP)?.parse().ok()?;
        let service = label(SERVICE_LABEL)?;
        let (passenger, number, finished_ms): (String, u32, i64) = self
            .readers
            .get()
            .ok()?
            .query_row(
                "SELECT ticket_id, number, finished_ms FROM trips
                 WHERE id = ?1 AND finished_ms IS NOT NULL",
                [trip.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok()?;
        if service != service_name(fleet, passenger.parse::<TicketId>().ok()?, number) {
            return None;
        }
        let ended_ms = container.created_ms.max(u64::try_from(finished_ms).ok()?);
        if now.saturating_sub(ended_ms) < min_age_ms {
            return None;
        }
        match self.service_driver(service).inspect(service).await {
            Ok(None) => Some(trip),
            _ => None,
        }
    }
}
