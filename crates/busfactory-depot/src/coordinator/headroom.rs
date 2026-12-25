use busfactory_depot_core::headroom::{self, Backoff, Trip, BUS_BACKOFF_MS, CLASS_BACKOFF_MS};
use busfactory_depot_core::{DepotError, PassengerRequest};
use rusqlite::Connection;

use super::{lock, Coordinator, LOAD_TTL_MS};
use crate::audit;
use crate::store::{self, internal, Record};

impl Coordinator {
    pub fn report_memory_available(&self, bus: &str, bytes: u64) {
        lock(&self.mem_available).insert(bus.to_string(), (bytes, self.clock.now_ms()));
    }

    pub(super) fn memory_available(&self, bus: &str) -> Option<u64> {
        let now = self.clock.now_ms();
        lock(&self.mem_available)
            .get(bus)
            .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS)
            .map(|(bytes, _)| *bytes)
    }

    pub(super) fn class_held(&self, request: &PassengerRequest) -> bool {
        let backoff = lock(&self.backoff);
        let now = self.clock.now_ms();
        request
            .arms()
            .iter()
            .any(|arm| backoff.class_held(&arm.similarity_key(), now))
    }

    pub(super) fn without_reserve(&self, request: &PassengerRequest) -> Option<PassengerRequest> {
        (request.reserve_memory_bytes.is_some() && self.class_held(request)).then(|| {
            PassengerRequest {
                reserve_memory_bytes: None,
                ..request.clone()
            }
        })
    }

    pub(super) fn bus_backoff_until(&self, bus: &str) -> Option<String> {
        lock(&self.backoff)
            .bus_until(bus, self.clock.now_ms())
            .map(audit::utc)
    }

    pub(super) fn release_backed_off(&self, queued: &mut [Record]) -> Result<(), DepotError> {
        let db = lock(&self.db);
        for record in queued.iter_mut() {
            let Some(whole) = self.without_reserve(&record.passenger.request) else {
                continue;
            };
            store::set_request(&db, record.passenger.id, &whole)?;
            record.passenger.request = whole;
        }
        Ok(())
    }

    pub(super) fn back_off_after(
        &self,
        db: &Connection,
        trip: &str,
        oomed: bool,
    ) -> Result<(), DepotError> {
        let (request, bus, passenger): (String, Option<String>, String) = db
            .query_row(
                "SELECT j.request, a.bus_id, j.id FROM trips a JOIN passengers j ON j.id = a.ticket_id
                 WHERE a.id = ?1",
                [trip],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(internal)?;
        let request: PassengerRequest = serde_json::from_str(&request).map_err(internal)?;
        let (Some(bus), true) = (bus, headroom::gap(&request) > 0) else {
            return Ok(());
        };
        let report = store::report(db, trip)?;
        let stalled = report.as_ref().filter(|r| store::was_starved(r));
        let why = if oomed || report.as_ref().is_some_and(|r| r.oom_killed) {
            "oom kill".to_string()
        } else if let Some(report) = stalled {
            match report.memory_stall_percent {
                Some(percent) => format!("memory stall {percent}%"),
                None => "memory starved".to_string(),
            }
        } else {
            return Ok(());
        };
        let now = self.clock.now_ms();
        let trip = Trip {
            class: request.similarity_key(),
            bus: bus.clone(),
            passenger,
            why,
            class_until_ms: now + CLASS_BACKOFF_MS,
            bus_until_ms: now + BUS_BACKOFF_MS,
        };
        let host = lock(&self.seen_buses)
            .iter()
            .find(|w| w.id == bus)
            .map_or(bus, |w| w.hostname.clone());
        audit::record(
            db,
            now,
            "coordinator",
            "reserve_backoff",
            &host,
            serde_json::to_value(&trip).map_err(internal)?,
        )?;
        lock(&self.backoff).apply(&trip);
        Ok(())
    }

    pub(super) fn restored_backoff(db: &Connection, now: u64) -> Result<Backoff, DepotError> {
        let mut backoff = Backoff::default();
        for entry in audit::since(db, now.saturating_sub(CLASS_BACKOFF_MS))? {
            if let (true, Ok(trip)) = (
                entry.kind == "reserve_backoff",
                serde_json::from_value::<Trip>(entry.detail),
            ) {
                backoff.apply(&trip);
            }
        }
        Ok(backoff)
    }
}
