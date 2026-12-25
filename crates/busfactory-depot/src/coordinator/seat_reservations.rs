use busfactory_depot_core::report::FinalReport;
use busfactory_depot_core::seat_reservations::{
    summarize, SeatReservationReport, SeatReservationSample, MAX_DAYS,
};
use busfactory_depot_core::{DepotError, ErrorCode, PassengerRequest};

use super::Coordinator;
use crate::auth::Principal;
use crate::store::{int, internal, measured_peak, was_starved};

const DAY_MS: u64 = 86_400_000;

impl Coordinator {
    pub fn seat_reservations(
        &self,
        who: &Principal,
        days: u32,
    ) -> Result<SeatReservationReport, DepotError> {
        if days == 0 || days > MAX_DAYS {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("days is 1 to {MAX_DAYS}"),
            ));
        }
        let now = self.clock.now_ms();
        let since = now.saturating_sub(u64::from(days) * DAY_MS);
        let owner = (!who.operator).then_some(who.name.as_str());
        let db = self.readers.get()?;
        let mut statement = db
            .prepare(
                "SELECT j.request, a.report, a.started_ms, a.finished_ms
                 FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.finished_ms >= ?1 AND a.report IS NOT NULL AND (?2 IS NULL OR j.principal = ?2)
                 ORDER BY a.finished_ms DESC, a.id DESC",
            )
            .map_err(internal)?;
        let rows = statement
            .query_map(rusqlite::params![int(since), owner], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(internal)?;
        let mut samples = Vec::new();
        for row in rows {
            let (request, report, started, finished) = row.map_err(internal)?;
            let (Ok(request), Ok(report)) = (
                serde_json::from_str::<PassengerRequest>(&request),
                serde_json::from_str::<FinalReport>(&report),
            ) else {
                continue;
            };
            let run_ms = started.map_or(0, |s| u64::try_from(finished - s).unwrap_or(0));
            samples.push(SeatReservationSample {
                key: request.similarity_key(),
                profile: request.profile.clone(),
                image: request.image.clone(),
                command: request.class.as_ref().map_or_else(
                    || {
                        request
                            .argv
                            .iter()
                            .take(2)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" ")
                    },
                    |class| format!("class {class}"),
                ),
                limit_memory_bytes: request.resources.memory_bytes,
                reserved_memory_bytes: request.seat_reservation().memory_bytes,
                peak_anon_bytes: measured_peak(&report).filter(|_| !was_starved(&report)),
                cpu_millicores: report
                    .cpu_usec
                    .filter(|_| run_ms > 0)
                    .map(|usec| usec / run_ms),
            });
        }
        Ok(SeatReservationReport {
            days,
            observed_at_ms: now,
            passengers: u32::try_from(samples.len()).unwrap_or(u32::MAX),
            classes: summarize(&samples),
        })
    }
}
