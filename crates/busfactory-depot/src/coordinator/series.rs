use std::collections::{BTreeMap, BTreeSet, VecDeque};

use busfactory_depot_core::api::{FleetStatus, SeriesResponse};
use busfactory_depot_core::stats::{self, Bucket, BusPoint, Gate, Level, Load, TripEnd, TripRow};
use busfactory_depot_core::{DepotError, ErrorCode, PassengerState};

use super::fleet::{Leg, Timings};
use super::{lock, Coordinator};
use crate::store::internal;

pub(super) const TOUCHED_BY_ACCEPT: &str = "SELECT id FROM passengers WHERE created_ms >= ?1";
pub(super) const TOUCHED_BY_START: &str = "SELECT ticket_id FROM trips WHERE started_ms >= ?1";
pub(super) const TOUCHED_BY_FINISH: &str = "SELECT ticket_id FROM trips WHERE finished_ms >= ?1";
pub(super) const LEGS: &str =
    "SELECT j.id, j.created_ms, COALESCE(json_extract(j.request, '$.profile'), 'default'),
        j.queue, t.created_ms, t.started_ms, t.state, COALESCE(t.finished_ms, t.updated_ms), t.gone,
        j.trip_id = t.id, t.reason
    FROM passengers j JOIN trips t ON t.ticket_id = j.id WHERE j.id = ?1 ORDER BY t.number";
pub(super) const RUNS: &str = "SELECT a.finished_ms - a.started_ms, a.finished_ms, j.queue
    FROM trips a JOIN passengers j ON j.id = a.ticket_id
    WHERE a.started_ms IS NOT NULL AND a.finished_ms IS NOT NULL AND a.finished_ms >= ?1";
pub(super) const PEAKS: &str = "SELECT json_extract(a.report, '$.peak_memory_bytes'),
        json_extract(j.request, '$.resources.memory_bytes')
    FROM trips a JOIN passengers j ON j.id = a.ticket_id
    WHERE a.report IS NOT NULL AND a.finished_ms >= ?1";
pub(super) const CANCELLED: &str = "SELECT COUNT(*) FROM trips
    WHERE state = 'cancelled' AND started_ms IS NULL AND finished_ms >= ?1";
const OUTAGES: &str = "SELECT key, value FROM meta WHERE key >= 'outage:' AND key < 'outage;'";

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;
const WEEK_MS: u64 = 7 * DAY_MS;
const MINUTES_KEPT: usize = 1440;
const HOURS_KEPT: usize = 168;

#[derive(Default)]
struct Rings {
    minutes: VecDeque<Bucket>,
    hours: VecDeque<Bucket>,
}

#[derive(Default)]
pub(super) struct Sampler {
    folded_to_ms: Option<u64>,
    open: BTreeSet<String>,
    fleet: Rings,
    queues: BTreeMap<String, Rings>,
    buses: BTreeMap<String, VecDeque<BusPoint>>,
    gates: BTreeMap<String, Gate>,
    pub(super) measured: Option<FleetStatus>,
    pub(super) load: Option<Load>,
}

fn trip_end(state: PassengerState, started: bool, gone: bool) -> Option<TripEnd> {
    match state {
        PassengerState::Succeeded => Some(TripEnd::Succeeded),
        PassengerState::Failed => Some(TripEnd::Failed),
        PassengerState::TimedOut if started => Some(TripEnd::TimedOut),
        PassengerState::TimedOut | PassengerState::Unschedulable => Some(TripEnd::Expired),
        PassengerState::Cancelled => Some(TripEnd::Cancelled),
        PassengerState::InfrastructureFailed | PassengerState::OutcomeUnknown if started => {
            Some(TripEnd::Lost)
        }
        PassengerState::InfrastructureFailed | PassengerState::OutcomeUnknown => {
            Some(TripEnd::Expired)
        }
        _ => gone.then_some(TripEnd::Lost),
    }
}

fn trip_rows(legs: &[Leg]) -> Result<Vec<(String, TripRow)>, DepotError> {
    let by_rule = |reason: &str| {
        let rule = [
            "at a time on",
            "is at its limit",
            "on cache key",
            "is unreachable",
            "to clear (",
            "control plane degraded",
            "waits up to",
        ]
        .iter()
        .any(|part| reason.contains(part))
            || reason
                .split("waits for ")
                .skip(1)
                .any(|rest| !rest.starts_with("disk"));
        let room = ["(wants ", "waits for disk", "GPUs free"]
            .iter()
            .any(|part| reason.contains(part));
        rule && !room
    };
    let mut rows = Vec::with_capacity(legs.len());
    for trips in legs.chunk_by(|a, b| a.passenger == b.passenger) {
        for (number, leg) in trips.iter().enumerate() {
            let state: PassengerState = leg.state.parse()?;
            let ended = state.is_settled() || leg.gone;
            rows.push((
                leg.queue.clone(),
                TripRow {
                    passenger: leg.passenger.clone(),
                    created_ms: if number == 0 {
                        leg.accepted
                    } else {
                        leg.created
                    },
                    started_ms: leg.started,
                    ended_ms: ended.then_some(leg.left),
                    end: trip_end(state, leg.started.is_some(), leg.gone),
                    by_rule: state == PassengerState::Queued
                        && leg.reason.as_deref().is_some_and(by_rule),
                },
            ));
        }
    }
    Ok(rows)
}

fn folded_from(back: Option<u64>, width: u64, floor: u64) -> u64 {
    back.map_or(floor, |at| at + width)
}

fn extend(rings: &mut Rings, rows: &[TripRow], end: u64) {
    let minutes_from = folded_from(
        rings.minutes.back().map(|b| b.at_ms),
        MINUTE_MS,
        end.saturating_sub(DAY_MS),
    );
    let minutes = end.saturating_sub(minutes_from) / MINUTE_MS;
    if minutes > 0 {
        rings
            .minutes
            .extend(stats::fold(rows, minutes_from, MINUTE_MS, minutes as usize));
    }
    let hour_end = end / HOUR_MS * HOUR_MS;
    let hours_from = folded_from(
        rings.hours.back().map(|b| b.at_ms),
        HOUR_MS,
        hour_end.saturating_sub(WEEK_MS),
    );
    let hours = hour_end.saturating_sub(hours_from) / HOUR_MS;
    if hours > 0 {
        rings
            .hours
            .extend(stats::fold(rows, hours_from, HOUR_MS, hours as usize));
    }
    while rings.minutes.len() > MINUTES_KEPT {
        rings.minutes.pop_front();
    }
    while rings.hours.len() > HOURS_KEPT {
        rings.hours.pop_front();
    }
}

fn mark_partial(rings: &mut Rings, outages: &[(u64, u64)]) {
    for (buckets, width) in [(&mut rings.minutes, MINUTE_MS), (&mut rings.hours, HOUR_MS)] {
        for bucket in buckets.iter_mut() {
            if outages
                .iter()
                .any(|(from, to)| *from < bucket.at_ms + width && *to >= bucket.at_ms)
            {
                bucket.partial = true;
            }
        }
    }
}

fn scope_load(
    rings: &Rings,
    timings: &Timings,
    expired_last_hour: u32,
    gate: &mut Gate,
    end: u64,
    threshold_ms: u64,
) -> Load {
    let recent: Vec<&Bucket> = rings.minutes.iter().rev().take(60).collect();
    let events = |pick: fn(&Bucket) -> u32| -> Vec<u64> {
        recent
            .iter()
            .flat_map(|b| std::iter::repeat_n(b.at_ms, pick(b) as usize))
            .collect()
    };
    let accepted = stats::rate(&events(|b| b.accepted), end);
    let finished = stats::rate(&events(|b| b.finished), end);
    let busy: Vec<&&Bucket> = recent
        .iter()
        .filter(|b| b.waiting_for_room.max > 0)
        .collect();
    let peak = rings
        .minutes
        .iter()
        .map(|b| b.running.max)
        .max()
        .unwrap_or(0);
    let nominal = timings
        .mean_run_ms
        .filter(|mean| *mean > 0)
        .map_or(0.0, |mean| f64::from(peak) * HOUR_MS as f64 / mean as f64);
    let (rate, source) = stats::service_rate(
        busy.iter().map(|b| b.finished).sum(),
        busy.len() as u64 * MINUTE_MS,
        nominal,
    );
    let service = (rate > 0.0).then_some(rate);
    let last = rings.minutes.back().cloned().unwrap_or_default();
    let clear = service.and_then(|per_hour| stats::clear_ms(last.waiting_for_room.last, per_hour));
    Load {
        state: gate.step(
            end,
            clear,
            last.waiting_for_room.last,
            last.waiting_by_rule.last,
            expired_last_hour,
            threshold_ms,
        ),
        clear_ms: clear,
        accepted_per_hour: accepted,
        finished_per_hour: finished,
        service_rate_per_hour: service,
        service_rate_source: source,
        offered_load: accepted.per_hour.zip(service).map(|(a, s)| a / s),
        in_system: last.in_system.last,
        queued: last.queued.last,
        running: last.running.last,
        waiting_for_room: last.waiting_for_room.last,
        waiting_by_rule: last.waiting_by_rule.last,
        queue_wait_ms: timings.queue_wait,
        run_ms: timings.run,
        queues: BTreeMap::new(),
    }
}

fn outages(db: &rusqlite::Connection) -> Result<Vec<(u64, u64)>, DepotError> {
    let mut statement = db.prepare(OUTAGES).map_err(internal)?;
    let rows = statement
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(internal)?;
    let mut found = Vec::new();
    for row in rows {
        let (key, end) = row.map_err(internal)?;
        let from = key
            .trim_start_matches("outage:")
            .parse::<u64>()
            .unwrap_or(0);
        found.push((from, end.parse::<u64>().unwrap_or(0)));
    }
    Ok(found)
}

impl Coordinator {
    pub fn sample(&self) -> Result<(), DepotError> {
        let now = self.clock.now_ms();
        let end = now / MINUTE_MS * MINUTE_MS;
        let mut sampler = lock(&self.sampler);
        if sampler.folded_to_ms.is_some_and(|done| end <= done) {
            return Ok(());
        }
        if sampler
            .folded_to_ms
            .is_some_and(|done| end.saturating_sub(done) > DAY_MS)
        {
            *sampler = Sampler::default();
        }
        let replay = sampler.folded_to_ms.is_none();
        let db = self.readers.get()?;
        let horizon = if replay { WEEK_MS } else { DAY_MS };
        let legs = self.legs(&db, now.saturating_sub(horizon), &sampler.open)?;
        let measured = self.measure(&db, &legs, now)?;
        let outages = outages(&db)?;
        let rows = trip_rows(&legs)?;
        tracing::debug!(legs = legs.len(), replay, "series tick");

        let config = self.config();
        let mut names: BTreeSet<String> = config.queues().keys().cloned().collect();
        names.extend(rows.iter().map(|(queue, _)| queue.clone()));
        names.extend(sampler.queues.keys().cloned());
        let all: Vec<TripRow> = rows.iter().map(|(_, row)| row.clone()).collect();
        let Sampler {
            fleet,
            queues,
            gates,
            buses,
            ..
        } = &mut *sampler;
        extend(fleet, &all, end);
        mark_partial(fleet, &outages);
        let expired = |queue: Option<&str>| {
            rows.iter()
                .filter(|(name, row)| {
                    row.end == Some(TripEnd::Expired)
                        && row.ended_ms.is_some_and(|at| at + HOUR_MS > now)
                        && queue.is_none_or(|wanted| wanted == name)
                })
                .count() as u32
        };
        let threshold_ms = config.overload_clear_seconds() * 1000;
        let mut by_queue = BTreeMap::new();
        for name in &names {
            let own: Vec<TripRow> = rows
                .iter()
                .filter(|(queue, _)| queue == name)
                .map(|(_, row)| row.clone())
                .collect();
            let rings = queues.entry(name.clone()).or_default();
            extend(rings, &own, end);
            mark_partial(rings, &outages);
            let timings = measured
                .queues
                .get(name)
                .map_or_else(Timings::default, |t| Timings {
                    queue_wait: t.queue_wait,
                    run: t.run,
                    mean_run_ms: t.mean_run_ms,
                });
            let gate = gates.entry(name.clone()).or_default();
            by_queue.insert(
                name.clone(),
                scope_load(
                    rings,
                    &timings,
                    expired(Some(name)),
                    gate,
                    end,
                    threshold_ms,
                ),
            );
        }
        let gate = gates.entry(String::new()).or_default();
        let mut load = scope_load(
            fleet,
            &measured.fleet,
            expired(None),
            gate,
            end,
            threshold_ms,
        );
        load.queues = by_queue;

        let bus_minute = end.saturating_sub(MINUTE_MS);
        for bus in lock(&self.seen_buses).iter() {
            let reserved = bus.reserved.map_or(0, |r| (r.nano_cpus / 1_000_000) as u32);
            let busy = bus.load.as_ref().and_then(|l| l.cpu_busy_pct).unwrap_or(0);
            let ring = buses.entry(bus.id.clone()).or_default();
            ring.retain(|point| point.at_ms != bus_minute);
            ring.push_back(BusPoint {
                at_ms: bus_minute,
                partial: false,
                reserved_cpu_millis: Level {
                    last: reserved,
                    max: reserved,
                },
                measured_cpu_busy_pct: Level {
                    last: busy,
                    max: busy,
                },
            });
            while ring.len() > MINUTES_KEPT {
                ring.pop_front();
            }
        }

        sampler.open = legs
            .iter()
            .filter(|leg| leg.current && !leg.gone)
            .filter(|leg| {
                leg.state
                    .parse::<PassengerState>()
                    .is_ok_and(|state| !state.is_settled())
            })
            .map(|leg| leg.passenger.clone())
            .collect();
        sampler.measured = Some(measured.status);
        sampler.load = Some(load);
        sampler.folded_to_ms = Some(end);
        Ok(())
    }

    pub fn series(&self, window: &str, queue: Option<&str>) -> Result<SeriesResponse, DepotError> {
        let (points, step) = match window {
            "1h" => (60, 1),
            "6h" => (72, 5),
            "24h" => (96, 15),
            other => {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("window must be 1h, 6h or 24h, got {other:?}"),
                ))
            }
        };
        if lock(&self.sampler).folded_to_ms.is_none() {
            self.sample()?;
        }
        let sampler = lock(&self.sampler);
        let rings = match queue {
            None => &sampler.fleet,
            Some(name) => sampler.queues.get(name).ok_or_else(|| {
                DepotError::new(
                    ErrorCode::NotFound,
                    format!(
                        "no queue {name:?}; the queues are {}",
                        sampler
                            .queues
                            .keys()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            })?,
        };
        let wanted = points * step;
        let mut minutes: Vec<Bucket> = rings.minutes.iter().rev().take(wanted).cloned().collect();
        minutes.reverse();
        let oldest = minutes.first().map_or(
            sampler.folded_to_ms.unwrap_or(0).saturating_sub(MINUTE_MS),
            |b| b.at_ms,
        );
        let missing = wanted - minutes.len();
        let mut padded: Vec<Bucket> = (0..missing)
            .map(|n| Bucket {
                at_ms: oldest.saturating_sub((missing - n) as u64 * MINUTE_MS),
                partial: true,
                ..Bucket::default()
            })
            .collect();
        padded.extend(minutes);
        let folded: Vec<Bucket> = padded.chunks(step).map(stats::downsample).collect();
        let span = step as u64 * MINUTE_MS;
        let buses = sampler
            .buses
            .iter()
            .map(|(bus, ring)| {
                let line = folded
                    .iter()
                    .map(|point| {
                        let inside: Vec<&BusPoint> = ring
                            .iter()
                            .filter(|s| s.at_ms >= point.at_ms && s.at_ms < point.at_ms + span)
                            .collect();
                        let Some(last) = inside.last() else {
                            return BusPoint {
                                at_ms: point.at_ms,
                                partial: true,
                                ..BusPoint::default()
                            };
                        };
                        BusPoint {
                            at_ms: point.at_ms,
                            partial: inside.len() < step || inside.iter().any(|s| s.partial),
                            reserved_cpu_millis: Level {
                                last: last.reserved_cpu_millis.last,
                                max: inside
                                    .iter()
                                    .map(|s| s.reserved_cpu_millis.max)
                                    .max()
                                    .unwrap_or(0),
                            },
                            measured_cpu_busy_pct: Level {
                                last: last.measured_cpu_busy_pct.last,
                                max: inside
                                    .iter()
                                    .map(|s| s.measured_cpu_busy_pct.max)
                                    .max()
                                    .unwrap_or(0),
                            },
                        }
                    })
                    .collect();
                (bus.clone(), line)
            })
            .collect();
        Ok(SeriesResponse {
            window: window.to_string(),
            step_ms: span,
            observed_at_ms: self.clock.now_ms(),
            queue: queue.map(str::to_string),
            points: folded,
            buses,
        })
    }

    pub(super) async fn series_loop(&self) {
        loop {
            if let Err(e) = self.sample() {
                tracing::warn!(error = %e, "the series tick failed");
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_statement_the_tick_runs_names_an_index_on_a_journal_from_the_fixture_993() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(include_str!("../../tests/data/journal_100.sql"))
            .unwrap();
        let db = crate::store::open(&path, "home").unwrap();
        let statements = [
            TOUCHED_BY_ACCEPT,
            TOUCHED_BY_START,
            TOUCHED_BY_FINISH,
            LEGS,
            RUNS,
            PEAKS,
            CANCELLED,
            OUTAGES,
        ];
        for sql in statements {
            let mut explain = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let params = vec![0i64; explain.parameter_count()];
            let plan: Vec<String> = explain
                .query_map(rusqlite::params_from_iter(params), |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(!plan.is_empty(), "{sql}");
            for line in plan {
                assert!(
                    !line.starts_with("SCAN")
                        && (!line.starts_with("SEARCH") || line.contains("USING")),
                    "{sql}\n{line}"
                );
            }
        }
    }
}
