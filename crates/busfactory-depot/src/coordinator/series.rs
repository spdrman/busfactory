use std::collections::{BTreeMap, BTreeSet, VecDeque};

use busfactory_depot_core::api::{FleetStatus, SeriesResponse};
use busfactory_depot_core::stats::{
    self, Advice, Bucket, BusPoint, BusyHour, Gate, Level, Load, TripEnd, TripRow,
};
use busfactory_depot_core::{DepotError, ErrorCode, PassengerState, ResourceRequest};

use std::sync::Arc;

use super::fleet::{Leg, Timings, DAY_MS, HOUR_MS};
use super::{lock, Coordinator};
use crate::store::internal;

pub(super) const TOUCHED_BY_ACCEPT: &str = "SELECT id FROM passengers WHERE created_ms >= ?1";
pub(super) const TOUCHED_BY_START: &str = "SELECT ticket_id FROM trips WHERE started_ms >= ?1";
pub(super) const TOUCHED_BY_FINISH: &str = "SELECT ticket_id FROM trips WHERE finished_ms >= ?1";
pub(super) const LEGS: &str =
    "SELECT j.id, j.created_ms, COALESCE(json_extract(j.request, '$.profile'), 'default'),
        j.queue, t.created_ms, t.started_ms, t.state, COALESCE(t.finished_ms, t.updated_ms), t.gone,
        j.trip_id = t.id, t.reason,
        COALESCE(json_extract(j.request, '$.resources.nano_cpus'), 0),
        COALESCE(json_extract(j.request, '$.resources.memory_bytes'), 0),
        COALESCE(
            CASE WHEN json_extract(t.report, '$.oom_killed') = 1 THEN NULL
                ELSE json_extract(t.report, '$.peak_anon_bytes') END,
            json_extract(t.report, '$.peak_memory_bytes')),
        j.submit_group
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
const OPEN_PASSENGERS: &str =
    "SELECT j.submit_group, j.principal, json_extract(j.request, '$.project'),
        t.started_ms IS NOT NULL
    FROM passengers j JOIN trips t ON t.id = j.trip_id
    WHERE t.finished_ms IS NULL AND t.gone = 0";
const OUTAGES: &str = "SELECT key, value FROM meta WHERE key >= 'outage:' AND key < 'outage;'";

const MINUTE_MS: u64 = 60_000;
const WEEK_MS: u64 = 7 * DAY_MS;
const MINUTES_KEPT: usize = 1440;
const HOURS_KEPT: usize = 168;

#[derive(Clone, Default)]
struct Rings {
    minutes: VecDeque<Bucket>,
    hours: VecDeque<Bucket>,
    busy: VecDeque<BusyHour>,
}

#[derive(Clone, Default)]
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

fn extend(rings: &mut Rings, rows: &[TripRow], legs: &[&Leg], end: u64, covered_from: u64) {
    let minutes_from = end.saturating_sub(DAY_MS);
    rings.minutes = stats::fold(
        rows,
        minutes_from,
        MINUTE_MS,
        ((end - minutes_from) / MINUTE_MS) as usize,
    )
    .into();
    let hour_end = end / HOUR_MS * HOUR_MS;
    rings.hours.retain(|bucket| bucket.at_ms < covered_from);
    rings.busy.retain(|hour| hour.at_ms < covered_from);
    let hours_from = rings
        .hours
        .back()
        .map_or(hour_end.saturating_sub(WEEK_MS).max(covered_from), |b| {
            b.at_ms + HOUR_MS
        });
    let hours = hour_end.saturating_sub(hours_from) / HOUR_MS;
    if hours > 0 {
        rings
            .hours
            .extend(stats::fold(rows, hours_from, HOUR_MS, hours as usize));
        let mut fresh = stats::busy_hours(rows, hours_from, hours as usize);
        annotate(&mut fresh, legs);
        rings.busy.extend(fresh);
    }
    while rings.hours.len() > HOURS_KEPT {
        rings.hours.pop_front();
    }
    while rings.busy.len() > HOURS_KEPT {
        rings.busy.pop_front();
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

fn annotate(hours: &mut [BusyHour], legs: &[&Leg]) {
    let Some(first) = hours.first().map(|hour| hour.at_ms) else {
        return;
    };
    let index = |at: u64| {
        at.checked_sub(first)
            .map(|since| (since / HOUR_MS) as usize)
    };
    let mut grouped = BTreeSet::new();
    for leg in legs {
        if let Some(hour) = leg.started.and_then(index).and_then(|i| hours.get_mut(i)) {
            let sum = hour.runs.entry(leg.profile.clone()).or_default();
            sum.runs += 1;
            sum.cpu_nano += leg.cpu_nano;
            sum.memory_bytes += leg.memory_bytes;
            sum.peaks.extend(leg.peak_bytes);
        }
        if let Some(group) = leg.group.as_ref() {
            if grouped.insert(leg.passenger.as_str()) {
                if let Some(hour) = index(leg.accepted).and_then(|i| hours.get_mut(i)) {
                    hour.groups.push((leg.accepted, group.clone()));
                }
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
    advice: Advice,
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
        oldest_pending_age_ms: timings.oldest_pending_age_ms,
        queue_wait_ms: timings.queue_wait,
        queue_wait_ms_day: timings.queue_wait_day,
        run_ms: timings.run,
        advice,
        queues: BTreeMap::new(),
        groups_active: 0,
        groups: BTreeMap::new(),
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
        let mut next = {
            let held = lock(&self.sampler);
            match held.folded_to_ms {
                Some(done) if end <= done => return Ok(()),
                Some(done) if end.saturating_sub(done) <= DAY_MS => held.clone(),
                _ => Sampler::default(),
            }
        };
        let replay = next.folded_to_ms.is_none();
        let horizon = if replay { WEEK_MS } else { DAY_MS };
        let covered_from = now.saturating_sub(horizon).div_ceil(HOUR_MS) * HOUR_MS;
        let (legs, measured, outages) = {
            let db = self.readers.get()?;
            let legs = self.legs(&db, now.saturating_sub(horizon), &next.open)?;
            let measured = self.measure(&db, &legs, now)?;
            (legs, measured, outages(&db)?)
        };
        let rows = trip_rows(&legs)?;
        tracing::debug!(legs = legs.len(), replay, "series tick");

        let config = self.config();
        let mut names: BTreeSet<String> = config.queues().keys().cloned().collect();
        names.extend(rows.iter().map(|(queue, _)| queue.clone()));
        names.extend(next.queues.keys().cloned());
        let all: Vec<TripRow> = rows.iter().map(|(_, row)| row.clone()).collect();
        let Sampler {
            fleet,
            queues,
            gates,
            buses,
            ..
        } = &mut next;
        let all_legs: Vec<&Leg> = legs.iter().collect();
        extend(fleet, &all, &all_legs, end, covered_from);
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
        let queue_config = config.queues();
        let seen = lock(&self.seen_buses).clone();
        let capacity = |queue: Option<&str>| -> Vec<(String, ResourceRequest)> {
            let named = queue
                .and_then(|name| queue_config.get(name))
                .map(|queue| queue.buses.as_slice())
                .unwrap_or_default();
            seen.iter()
                .filter(|bus| bus.eligible && (named.is_empty() || named.contains(&bus.id)))
                .map(|bus| (bus.id.clone(), bus.total))
                .collect()
        };
        let mut by_queue = BTreeMap::new();
        for name in &names {
            let own: Vec<TripRow> = rows
                .iter()
                .filter(|(queue, _)| queue == name)
                .map(|(_, row)| row.clone())
                .collect();
            let rings = queues.entry(name.clone()).or_default();
            let own_legs: Vec<&Leg> = legs.iter().filter(|leg| leg.queue == *name).collect();
            extend(rings, &own, &own_legs, end, covered_from);
            mark_partial(rings, &outages);
            let advice = stats::advise(rings.busy.make_contiguous(), &capacity(Some(name)));
            let timings = measured.queues.get(name).cloned().unwrap_or_default();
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
                    advice,
                ),
            );
        }
        let advice = stats::advise(fleet.busy.make_contiguous(), &capacity(None));
        let gate = gates.entry(String::new()).or_default();
        let mut load = scope_load(
            fleet,
            &measured.fleet,
            expired(None),
            gate,
            end,
            threshold_ms,
            advice,
        );
        load.queues = by_queue;
        {
            let db = self.readers.get()?;
            let mut open = db.prepare(OPEN_PASSENGERS).map_err(internal)?;
            let rows = open
                .query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                })
                .map_err(internal)?;
            for row in rows {
                let (group, principal, project, started) = row.map_err(internal)?;
                let key = group.unwrap_or_else(|| match project.filter(|p| !p.is_empty()) {
                    Some(project) => format!("@{principal}/{project}"),
                    None => format!("@{principal}"),
                });
                let count = load.groups.entry(key).or_default();
                if started {
                    count.running += 1;
                } else {
                    count.queued += 1;
                }
            }
            load.groups_active = u32::try_from(load.groups.len()).unwrap_or(u32::MAX);
        }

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

        next.open = legs
            .iter()
            .filter(|leg| leg.current && !leg.gone)
            .filter(|leg| {
                leg.state
                    .parse::<PassengerState>()
                    .is_ok_and(|state| !state.is_settled())
            })
            .map(|leg| leg.passenger.clone())
            .collect();
        next.measured = Some(measured.status);
        next.load = Some(load);
        next.folded_to_ms = Some(end);
        let mut held = lock(&self.sampler);
        if held.folded_to_ms.is_none_or(|done| done < end) {
            *held = next;
        }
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
        let sampler = lock(&self.sampler);
        if sampler.folded_to_ms.is_none() {
            return Err(DepotError::new(
                ErrorCode::CoordinatorUnavailable,
                "the first tick of the sampler has not finished yet; try again in a moment",
            ));
        }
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
        let span = step as u64 * MINUTE_MS;
        let last_bin = sampler.folded_to_ms.unwrap_or(0).saturating_sub(MINUTE_MS) / span;
        let folded: Vec<Bucket> = (last_bin.saturating_sub(points as u64 - 1)..=last_bin)
            .map(|bin| {
                let inside: Vec<Bucket> = rings
                    .minutes
                    .iter()
                    .filter(|b| b.at_ms / span == bin)
                    .cloned()
                    .collect();
                let mut point = stats::downsample(&inside);
                point.at_ms = bin * span;
                point.partial |= inside.len() < step;
                point
            })
            .collect();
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

    pub async fn series_loop(self: Arc<Self>) {
        loop {
            let ticking = self.clone();
            match tokio::task::spawn_blocking(move || ticking.sample()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "the series tick failed"),
                Err(e) => tracing::warn!(error = %e, "the series tick did not finish"),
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

    #[test]
    fn every_wait_reason_the_classifier_reads_is_still_written_by_the_coordinator_993() {
        let source = [
            include_str!("../coordinator.rs"),
            include_str!("dispatch.rs"),
        ]
        .concat();
        for fragment in [
            "at a time on",
            "is at its limit",
            "on cache key",
            "is unreachable",
            "to clear (",
            "control plane degraded",
            "waits up to",
            "(wants ",
            "waits for disk",
            "GPUs free",
        ] {
            assert!(
                source.contains(fragment),
                "{fragment} is gone from the reasons"
            );
        }
    }

    #[test]
    fn a_queued_trip_counts_by_rule_only_for_a_rule_reason_993() {
        let leg = |reason: &str| Leg {
            passenger: "p".into(),
            accepted: 1,
            profile: "default".into(),
            queue: "default".into(),
            created: 1,
            started: None,
            state: "queued".into(),
            left: 2,
            gone: false,
            current: true,
            reason: Some(reason.into()),
            cpu_nano: 0,
            memory_bytes: 0,
            peak_bytes: None,
            group: None,
        };
        let by_rule = |reason: &str| trip_rows(&[leg(reason)]).unwrap()[0].1.by_rule;
        assert!(by_rule("queue fast is at its limit of 2 running"));
        assert!(by_rule(
            "waits for passenger a on cache key k; submit without the key to run now"
        ));
        assert!(by_rule(
            "held: control plane degraded (3 passes in a row over 5 s)"
        ));
        assert!(!by_rule("number 2 in the queue; cpu (wants 4, free 1)"));
        assert!(!by_rule(
            "number 2 in the queue; waits for disk on n1 (full)"
        ));
        assert!(!by_rule("number 2 in the queue; n1 has 0 of 2 GPUs free"));
    }

    fn hours_of_one_passenger(ticks: u64) -> (Vec<Bucket>, Vec<Bucket>) {
        use busfactory_depot_core::clock::FakeClock;
        use busfactory_depot_core::config::{DepotConfig, Image};
        use busfactory_depot_core::fake::FakeDriver;

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let hour_start: u64 = 1_800_000_000_000 / HOUR_MS * HOUR_MS;
        let created = hour_start + 10 * MINUTE_MS;
        {
            let db = rusqlite::Connection::open(dir.path().join("state/journal.sqlite")).unwrap();
            db.execute_batch(include_str!("../../tests/data/journal_100.sql"))
                .unwrap();
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES ('p', 'ci', 'p', '{}', 'p', ?1)",
                [created as i64],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms) VALUES ('p', 'p', 1, 'succeeded', ?1, ?2, ?3, ?2)",
                [created as i64, (created + 5 * MINUTE_MS) as i64, (created + MINUTE_MS) as i64],
            )
            .unwrap();
        }
        let open = |at: u64| {
            let clock = Arc::new(FakeClock::at(at));
            let backend = Arc::new(FakeDriver::new(clock.clone()));
            let mut config = DepotConfig::default();
            config.fleet.name = "home".into();
            config.server.state_dir = dir.path().join("state");
            config.images.insert(
                "rust".into(),
                Image {
                    reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                    platform: Default::default(),
                    toolchains: Vec::new(),
                },
            );
            (
                Coordinator::open(config, None, backend, clock.clone()).unwrap(),
                clock,
            )
        };
        let start = created - 5 * MINUTE_MS;
        let (live, clock) = open(start);
        live.sample().unwrap();
        for _ in 0..ticks {
            clock.advance(MINUTE_MS);
            live.sample().unwrap();
        }
        let live_hours: Vec<Bucket> = lock(&live.sampler).fleet.hours.iter().cloned().collect();
        drop(live);
        let (replay, _) = open(start + ticks * MINUTE_MS);
        replay.sample().unwrap();
        let replay_hours: Vec<Bucket> = lock(&replay.sampler).fleet.hours.iter().cloned().collect();
        (live_hours, replay_hours)
    }

    fn assert_live_hours_equal_a_replay(ticks: u64) {
        let (live, replay) = hours_of_one_passenger(ticks);
        let counted = |hours: &[Bucket]| hours.iter().map(|h| h.accepted + h.finished).sum::<u32>();
        assert_eq!(counted(&live), 2);
        assert_eq!(counted(&replay), 2);
        for hour in &replay {
            let same = live.iter().find(|h| h.at_ms == hour.at_ms);
            assert_eq!(same, Some(hour), "hour {}", hour.at_ms);
        }
    }

    #[test]
    fn the_hour_ring_of_a_day_and_two_hours_of_ticks_equals_a_replay_993() {
        assert_live_hours_equal_a_replay(26 * 60);
    }

    #[test]
    fn the_hour_ring_of_six_days_of_ticks_equals_a_replay_993() {
        assert_live_hours_equal_a_replay(6 * 24 * 60);
    }
}
