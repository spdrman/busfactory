use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ResourceRequest;

const HOUR_MS: f64 = 3_600_000.0;

pub fn percentile<T: Copy>(sorted: &[T], percent: usize) -> T {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct Spread {
    pub count: u32,
    pub p50: Option<u64>,
    pub p95: Option<u64>,
}

pub fn spread(values: &[u64]) -> Spread {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    Spread {
        count: u32::try_from(sorted.len()).unwrap_or(u32::MAX),
        p50: (sorted.len() >= 5).then(|| percentile(&sorted, 50)),
        p95: (sorted.len() >= 20).then(|| percentile(&sorted, 95)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TripEnd {
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Lost,
    Expired,
    Retried,
    Reclaimed,
    PinStopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TripRow {
    pub passenger: String,
    pub created_ms: u64,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub end: Option<TripEnd>,
    pub by_rule: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Level {
    pub last: u32,
    pub max: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Bucket {
    pub at_ms: u64,
    #[serde(default)]
    pub partial: bool,
    pub accepted: u32,
    pub started: u32,
    pub finished: u32,
    pub succeeded: u32,
    pub ended_early: u32,
    pub left_unserved: u32,
    pub requeued: u32,
    pub in_system: Level,
    pub queued: Level,
    pub running: Level,
    pub waiting_for_room: Level,
    pub waiting_by_rule: Level,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusPoint {
    pub at_ms: u64,
    pub partial: bool,
    pub reserved_cpu_millis: Level,
    pub measured_cpu_busy_pct: Level,
}

fn journeys_of(rows: &[TripRow]) -> BTreeMap<&str, Vec<&TripRow>> {
    let mut journeys: BTreeMap<&str, Vec<&TripRow>> = BTreeMap::new();
    for row in rows {
        journeys.entry(&row.passenger).or_default().push(row);
    }
    for journey in journeys.values_mut() {
        journey.sort_by_key(|row| row.created_ms);
    }
    journeys
}

fn has_left(journey: &[&TripRow], t: u64) -> bool {
    let last = journey[journey.len() - 1];
    last.end.is_some_and(|end| {
        !matches!(
            end,
            TripEnd::Retried | TripEnd::Reclaimed | TripEnd::PinStopped
        )
    }) && last.ended_ms.is_some_and(|at| at < t)
}

fn add_levels(journey: &[&TripRow], t: u64, levels: &mut [u32; 5]) {
    if journey[0].created_ms >= t || has_left(journey, t) {
        return;
    }
    levels[0] += 1;
    let running = journey.iter().any(|row| {
        row.started_ms.is_some_and(|at| at < t) && row.ended_ms.is_none_or(|at| at >= t)
    });
    if running {
        levels[2] += 1;
        return;
    }
    levels[1] += 1;
    let by_rule = journey
        .iter()
        .rev()
        .find(|row| row.created_ms < t)
        .is_some_and(|row| row.by_rule);
    levels[if by_rule { 4 } else { 3 }] += 1;
}

pub fn fold(rows: &[TripRow], from_ms: u64, bucket_ms: u64, count: usize) -> Vec<Bucket> {
    let journeys = journeys_of(rows);
    let mut buckets: Vec<Bucket> = (0..count)
        .map(|i| Bucket {
            at_ms: from_ms + i as u64 * bucket_ms,
            ..Bucket::default()
        })
        .collect();
    let mut bump = |at: u64, add: fn(&mut Bucket)| {
        if let Some(bucket) = at
            .checked_sub(from_ms)
            .and_then(|since| buckets.get_mut((since / bucket_ms) as usize))
        {
            add(bucket);
        }
    };
    for journey in journeys.values() {
        bump(journey[0].created_ms, |b| b.accepted += 1);
        if let Some(started) = journey.iter().find_map(|row| row.started_ms) {
            bump(started, |b| b.started += 1);
        }
        for (position, row) in journey.iter().enumerate() {
            let at = row.ended_ms.unwrap_or(row.created_ms);
            let later = position + 1 < journey.len();
            match row.end {
                Some(_) if later => bump(at, |b| b.requeued += 1),
                Some(TripEnd::Retried | TripEnd::Reclaimed | TripEnd::PinStopped) => {
                    bump(at, |b| b.requeued += 1);
                }
                Some(TripEnd::Succeeded) => bump(at, |b| {
                    b.finished += 1;
                    b.succeeded += 1;
                }),
                Some(TripEnd::Failed) => bump(at, |b| b.finished += 1),
                Some(TripEnd::TimedOut | TripEnd::Lost) => bump(at, |b| b.ended_early += 1),
                Some(TripEnd::Cancelled) if row.started_ms.is_some() => {
                    bump(at, |b| b.ended_early += 1);
                }
                Some(TripEnd::Cancelled | TripEnd::Expired) => bump(at, |b| b.left_unserved += 1),
                None => {}
            }
        }
    }
    let levels_at = |t: u64| -> [u32; 5] {
        let mut levels = [0u32; 5];
        for journey in journeys.values() {
            add_levels(journey, t, &mut levels);
        }
        levels
    };
    let mut before = levels_at(from_ms);
    for bucket in &mut buckets {
        let after = levels_at(bucket.at_ms + bucket_ms);
        let level = |i: usize| Level {
            last: after[i],
            max: before[i].max(after[i]),
        };
        bucket.in_system = level(0);
        bucket.queued = level(1);
        bucket.running = level(2);
        bucket.waiting_for_room = level(3);
        bucket.waiting_by_rule = level(4);
        before = after;
    }
    buckets
}

pub fn downsample(buckets: &[Bucket]) -> Bucket {
    let Some(last) = buckets.last() else {
        return Bucket::default();
    };
    let level = |pick: fn(&Bucket) -> Level| Level {
        last: pick(last).last,
        max: buckets.iter().map(|b| pick(b).max).max().unwrap_or(0),
    };
    let sum = |pick: fn(&Bucket) -> u32| buckets.iter().map(pick).sum();
    Bucket {
        at_ms: buckets[0].at_ms,
        partial: buckets.iter().any(|b| b.partial),
        accepted: sum(|b| b.accepted),
        started: sum(|b| b.started),
        finished: sum(|b| b.finished),
        succeeded: sum(|b| b.succeeded),
        ended_early: sum(|b| b.ended_early),
        left_unserved: sum(|b| b.left_unserved),
        requeued: sum(|b| b.requeued),
        in_system: level(|b| b.in_system),
        queued: level(|b| b.queued),
        running: level(|b| b.running),
        waiting_for_room: level(|b| b.waiting_for_room),
        waiting_by_rule: level(|b| b.waiting_by_rule),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rate {
    pub events: u32,
    pub window_ms: u64,
    pub per_hour: Option<f64>,
}

pub fn rate(at_ms: &[u64], now_ms: u64) -> Rate {
    let within = |window: u64| {
        at_ms
            .iter()
            .filter(|at| **at <= now_ms && now_ms - **at < window)
            .count()
    };
    const WINDOWS_MS: [u64; 3] = [900_000, 1_800_000, 3_600_000];
    for window in WINDOWS_MS {
        let events = within(window);
        if events >= 20 {
            return Rate {
                events: events as u32,
                window_ms: window,
                per_hour: Some(events as f64 * HOUR_MS / window as f64),
            };
        }
    }
    let widest = WINDOWS_MS[WINDOWS_MS.len() - 1];
    Rate {
        events: within(widest) as u32,
        window_ms: widest,
        per_hour: None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Measured,
    #[default]
    Nominal,
}

pub fn service_rate(finished: u32, busy_ms: u64, nominal_per_hour: f64) -> (f64, Source) {
    if finished >= 10 && busy_ms > 0 {
        (finished as f64 * HOUR_MS / busy_ms as f64, Source::Measured)
    } else {
        (nominal_per_hour, Source::Nominal)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Ok,
    Busy,
    Overloaded,
    Held,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Busy => "busy",
            State::Overloaded => "overloaded",
            State::Held => "held",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    state: State,
    above_since: Option<u64>,
    below_since: Option<u64>,
}

impl Gate {
    pub fn step(
        &mut self,
        now_ms: u64,
        clear_ms: Option<u64>,
        waiting_for_room: u32,
        waiting_by_rule: u32,
        expired_last_hour: u32,
        threshold_ms: u64,
    ) -> State {
        const HOLD_MS: u64 = 900_000;
        if expired_last_hour > 0 {
            self.state = State::Overloaded;
            self.above_since = None;
            self.below_since = None;
            return self.state;
        }
        if waiting_for_room == 0 && waiting_by_rule > 0 {
            self.above_since = None;
            return State::Held;
        }
        let clear = clear_ms.unwrap_or(0);
        if self.state == State::Overloaded {
            if clear.saturating_mul(2) < threshold_ms {
                let since = *self.below_since.get_or_insert(now_ms);
                if now_ms - since >= HOLD_MS {
                    self.state = State::Ok;
                    self.below_since = None;
                }
            } else {
                self.below_since = None;
            }
        } else if clear > threshold_ms {
            let since = *self.above_since.get_or_insert(now_ms);
            if now_ms - since >= HOLD_MS {
                self.state = State::Overloaded;
                self.above_since = None;
            }
        } else {
            self.above_since = None;
        }
        if self.state != State::Overloaded {
            self.state = if clear.saturating_mul(4) > threshold_ms {
                State::Busy
            } else {
                State::Ok
            };
        }
        self.state
    }
}

pub fn clear_ms(waiting_for_room: u32, service_per_hour: f64) -> Option<u64> {
    (service_per_hour > 0.0)
        .then(|| (waiting_for_room as f64 / service_per_hour * HOUR_MS).round() as u64)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    #[default]
    NotEnoughData,
    Measured,
    NoQueue,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Seats {
    pub p50: u32,
    pub p95: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Class {
    pub runs: u32,
    pub reserved_cpu_millis: u32,
    pub reserved_memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_peak_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Band {
    pub running: u32,
    pub hours: u32,
    pub wait_ms: Spread,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Advice {
    pub evidence: Evidence,
    pub busy_minutes: u32,
    pub busy_periods: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seats: Option<Seats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_seats: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seats_by_peak: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub binds: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub binds_by_peak: BTreeMap<String, String>,
    pub apart: bool,
    pub groups: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mix: BTreeMap<String, Class>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub busy_bands: Vec<Band>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusyMinute {
    pub minute: u8,
    pub running: u32,
    pub in_system: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassSum {
    pub runs: u32,
    pub cpu_nano: u64,
    pub memory_bytes: u64,
    pub peaks: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BusyHour {
    pub at_ms: u64,
    pub busy: Vec<BusyMinute>,
    pub waits_ms: Vec<u64>,
    pub runs: BTreeMap<String, ClassSum>,
    pub groups: Vec<(u64, String)>,
}

pub fn busy_hours(rows: &[TripRow], from_ms: u64, count: usize) -> Vec<BusyHour> {
    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 3_600_000;
    let journeys = journeys_of(rows);
    let mut order: Vec<&Vec<&TripRow>> = journeys.values().collect();
    order.sort_by_key(|journey| journey[0].created_ms);
    let mut hours: Vec<BusyHour> = (0..count)
        .map(|i| BusyHour {
            at_ms: from_ms + i as u64 * HOUR,
            ..BusyHour::default()
        })
        .collect();
    for journey in &order {
        let accepted = journey[0].created_ms;
        let first_start = journey.iter().find_map(|row| row.started_ms);
        if let Some((started, hour)) = first_start.zip(
            accepted
                .checked_sub(from_ms)
                .and_then(|since| hours.get_mut((since / HOUR) as usize)),
        ) {
            hour.waits_ms.push(started.saturating_sub(accepted));
        }
    }
    let mut next = 0;
    let mut active: Vec<&Vec<&TripRow>> = Vec::new();
    for minute in 0..count * 60 {
        let t = from_ms + (minute as u64 + 1) * MINUTE;
        while next < order.len() && order[next][0].created_ms < t {
            active.push(order[next]);
            next += 1;
        }
        active.retain(|journey| !has_left(journey, t));
        let mut levels = [0u32; 5];
        for journey in &active {
            add_levels(journey, t, &mut levels);
        }
        if levels[3] > 0 {
            hours[minute / 60].busy.push(BusyMinute {
                minute: (minute % 60) as u8,
                running: levels[2],
                in_system: levels[0],
            });
        }
    }
    hours
}

pub fn advise(hours: &[BusyHour], buses: &[(String, ResourceRequest)]) -> Advice {
    const MIN_BUSY_MINUTES: u32 = 120;
    const MIN_BUSY_PERIODS: u32 = 3;
    const PERIOD_GAP_MINUTES: u64 = 15;
    const PERIOD_BLOCK_MINUTES: u64 = 120;
    const MIN_BAND_HOURS: u32 = 6;
    const MIN_HOUR_BUSY_MINUTES: usize = 10;
    const MIN_GROUPS: u32 = 3;
    const APART: f64 = 1.5;
    let mut sorted: Vec<&BusyHour> = hours.iter().collect();
    sorted.sort_by_key(|hour| hour.at_ms);
    let mut busy_minutes = BTreeMap::new();
    for hour in &sorted {
        for busy in &hour.busy {
            busy_minutes.insert(hour.at_ms / 60_000 + u64::from(busy.minute), *busy);
        }
    }
    let mut busy_periods = 0u32;
    let mut previous: Option<u64> = None;
    let mut block_start = 0;
    for at in busy_minutes.keys() {
        if previous.is_none_or(|before| at - before > PERIOD_GAP_MINUTES)
            || at - block_start >= PERIOD_BLOCK_MINUTES
        {
            busy_periods += 1;
            block_start = *at;
        }
        previous = Some(*at);
    }
    let count = u32::try_from(busy_minutes.len()).unwrap_or(u32::MAX);
    let mut running: Vec<u32> = busy_minutes.values().map(|busy| busy.running).collect();
    running.sort_unstable();
    let evidence = if count == 0 {
        Evidence::NoQueue
    } else if count >= MIN_BUSY_MINUTES && busy_periods >= MIN_BUSY_PERIODS {
        Evidence::Measured
    } else {
        Evidence::NotEnoughData
    };
    let seats = (evidence == Evidence::Measured).then(|| Seats {
        p50: percentile(&running, 50),
        p95: percentile(&running, 95),
    });

    let mut sums: BTreeMap<&str, ClassSum> = BTreeMap::new();
    for hour in &sorted {
        for (profile, sum) in &hour.runs {
            let total = sums.entry(profile).or_default();
            total.runs += sum.runs;
            total.cpu_nano += sum.cpu_nano;
            total.memory_bytes += sum.memory_bytes;
            total.peaks.extend(&sum.peaks);
        }
    }
    let mix: BTreeMap<String, Class> = sums
        .into_iter()
        .map(|(profile, mut sum)| {
            let runs = u64::from(sum.runs.max(1));
            sum.peaks.sort_unstable();
            (
                profile.to_string(),
                Class {
                    runs: sum.runs,
                    reserved_cpu_millis: u32::try_from(sum.cpu_nano / runs / 1_000_000)
                        .unwrap_or(u32::MAX),
                    reserved_memory_bytes: sum.memory_bytes / runs,
                    p95_peak_bytes: (sum.peaks.len() >= 20).then(|| percentile(&sum.peaks, 95)),
                },
            )
        })
        .collect();
    let runs: u64 = mix.values().map(|class| u64::from(class.runs)).sum();
    let mean = |of: &dyn Fn(&Class) -> u64| -> u64 {
        mix.values()
            .map(|class| of(class) * u64::from(class.runs))
            .sum::<u64>()
            .checked_div(runs)
            .unwrap_or(0)
    };
    let mean_cpu = mean(&|class| u64::from(class.reserved_cpu_millis)) * 1_000_000;
    let arithmetic = |mean_memory: u64| -> (Option<u32>, BTreeMap<String, String>) {
        if mean_cpu == 0 || mean_memory == 0 || buses.is_empty() {
            return (None, BTreeMap::new());
        }
        let mut total = 0u64;
        let mut binds = BTreeMap::new();
        for (bus, size) in buses {
            let by_cpu = size.nano_cpus / mean_cpu;
            let by_memory = size.memory_bytes / mean_memory;
            total += by_cpu.min(by_memory);
            binds.insert(
                bus.clone(),
                if by_memory < by_cpu { "memory" } else { "cpu" }.to_string(),
            );
        }
        (Some(u32::try_from(total).unwrap_or(u32::MAX)), binds)
    };
    let (nominal_seats, binds) = arithmetic(mean(&|class| class.reserved_memory_bytes));
    let (seats_by_peak, binds_by_peak) = if mix.values().any(|class| class.p95_peak_bytes.is_some())
    {
        arithmetic(mean(&|class| {
            class.p95_peak_bytes.unwrap_or(class.reserved_memory_bytes)
        }))
    } else {
        (None, BTreeMap::new())
    };
    let apart = seats.zip(nominal_seats).is_some_and(|(measured, nominal)| {
        let (low, high) = (
            f64::from(measured.p50.min(nominal)).max(1.0),
            f64::from(measured.p50.max(nominal)),
        );
        high / low > APART
    });

    let mut groups: Vec<&str> = sorted
        .iter()
        .flat_map(|hour| &hour.groups)
        .filter(|(at, _)| busy_minutes.contains_key(&(at / 60_000)))
        .map(|(_, group)| group.as_str())
        .collect();
    groups.sort_unstable();
    groups.dedup();
    let groups = u32::try_from(groups.len()).unwrap_or(u32::MAX);
    let agents = seats.filter(|_| groups >= MIN_GROUPS).and_then(|seats| {
        let in_system: u64 = busy_minutes.values().map(|b| u64::from(b.in_system)).sum();
        let per_group = in_system as f64 / busy_minutes.len() as f64 / f64::from(groups);
        (per_group > 0.0).then(|| (f64::from(seats.p50) / per_group).round().max(1.0) as u32)
    });

    let mut bands: BTreeMap<u32, (u32, Vec<u64>)> = BTreeMap::new();
    for hour in &sorted {
        if hour.busy.len() < MIN_HOUR_BUSY_MINUTES {
            continue;
        }
        let mut levels: Vec<u32> = hour.busy.iter().map(|busy| busy.running).collect();
        levels.sort_unstable();
        let band = bands.entry(percentile(&levels, 50)).or_default();
        band.0 += 1;
        band.1.extend(&hour.waits_ms);
    }
    let busy_bands = bands
        .into_iter()
        .map(|(running, (hours, waits))| Band {
            running,
            hours,
            wait_ms: if hours >= MIN_BAND_HOURS {
                spread(&waits)
            } else {
                Spread {
                    count: u32::try_from(waits.len()).unwrap_or(u32::MAX),
                    p50: None,
                    p95: None,
                }
            },
        })
        .collect();

    Advice {
        evidence,
        busy_minutes: count,
        busy_periods,
        seats,
        nominal_seats,
        seats_by_peak,
        binds,
        binds_by_peak,
        apart,
        groups,
        agents,
        mix,
        busy_bands,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Load {
    pub state: State,
    pub clear_ms: Option<u64>,
    pub accepted_per_hour: Rate,
    pub finished_per_hour: Rate,
    pub service_rate_per_hour: Option<f64>,
    pub service_rate_source: Source,
    pub offered_load: Option<f64>,
    pub in_system: u32,
    pub queued: u32,
    pub running: u32,
    pub waiting_for_room: u32,
    pub waiting_by_rule: u32,
    #[serde(default)]
    pub oldest_pending_age_ms: Option<u64>,
    pub queue_wait_ms: Spread,
    #[serde(default)]
    pub queue_wait_ms_day: Spread,
    pub run_ms: Spread,
    #[serde(default)]
    pub advice: Advice,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub queues: BTreeMap<String, Load>,
    #[serde(default, skip_serializing_if = "crate::request::is_zero")]
    pub groups_active: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, GroupLoad>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupLoad {
    pub queued: u32,
    pub running: u32,
}

fn duration(ms: u64) -> String {
    match ms {
        0..=59_999 => format!("{}s", ms / 1000),
        60_000..=3_599_999 => format!("{}m", ms / 60_000),
        _ if ms % 3_600_000 < 60_000 => format!("{}h", ms / 3_600_000),
        _ => format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    }
}

impl Advice {
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        match (self.evidence, self.seats) {
            (Evidence::Measured, Some(seats)) => {
                let evidence = format!(
                    "{} busy minutes in {} busy periods",
                    self.busy_minutes, self.busy_periods
                );
                lines.push(match self.nominal_seats {
                    Some(nominal) => format!(
                        "the fleet ran {} passengers at once (p95 {}) while others waited ({evidence}), {nominal} on paper{}",
                        seats.p50,
                        seats.p95,
                        if self.apart {
                            ", more than 1.5 times apart"
                        } else {
                            ""
                        }
                    ),
                    None => format!(
                        "the fleet ran {} passengers at once (p95 {}) while others waited ({evidence})",
                        seats.p50, seats.p95
                    ),
                });
            }
            (Evidence::NoQueue, _) => {
                lines.push("nothing waited for room in the last 7 days".to_string())
            }
            _ => lines.push("not enough busy time yet to say how many passengers fit".to_string()),
        }
        let binds = |map: &BTreeMap<String, String>| {
            let mut by_limit: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (bus, limit) in map {
                by_limit.entry(limit).or_default().push(bus);
            }
            by_limit
                .into_iter()
                .map(|(limit, buses)| format!("{limit} binds on {}", buses.join(" and ")))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(nominal) = self.nominal_seats.filter(|_| !self.binds.is_empty()) {
            let mut line = format!("{}: {nominal} seats as reserved", binds(&self.binds));
            if let Some(peak) = self.seats_by_peak {
                line.push_str(&format!(
                    ", about {peak} by what the passengers used ({})",
                    binds(&self.binds_by_peak)
                ));
            }
            lines.push(line);
        }
        if let Some(agents) = self.agents {
            lines.push(format!(
                "about {agents} agents at a time ({} groups seen)",
                self.groups
            ));
        }
        if !self.busy_bands.is_empty() {
            lines.push("busy hours: running, hours, wait p50, wait p95".to_string());
            let value = |v: Option<u64>| v.map_or_else(|| "n/a".to_string(), duration);
            lines.extend(self.busy_bands.iter().map(|band| {
                format!(
                    "{:>3}  {:>4}  {:>6}  {:>6}  ({} samples)",
                    band.running,
                    band.hours,
                    value(band.wait_ms.p50),
                    value(band.wait_ms.p95),
                    band.wait_ms.count
                )
            }));
        }
        lines.join("\n")
    }
}

impl Load {
    pub fn render(&self) -> String {
        let rate = |label: &str, rate: &Rate| match rate.per_hour {
            Some(per_hour) => format!(
                "{label} {per_hour:.0}/h over {} min",
                rate.window_ms / 60_000
            ),
            None => format!("{label} {} in {} min", rate.events, rate.window_ms / 60_000),
        };
        let spread = |label: &str, spread: &Spread| {
            let value = |v: Option<u64>| v.map_or_else(|| "n/a".to_string(), duration);
            format!(
                "{label} p50 {}, p95 {} ({} samples)",
                value(spread.p50),
                value(spread.p95),
                spread.count
            )
        };
        let state = self.state.word();
        let mut lines = vec![match self.clear_ms {
            Some(ms) => format!("{state}, clears in {}", duration(ms)),
            None => state.to_string(),
        }];
        lines.push(format!(
            "queued {} ({} for room, {} by rule), running {}",
            self.queued, self.waiting_for_room, self.waiting_by_rule, self.running
        ));
        if self.groups_active > 0 {
            let counts: Vec<String> = self
                .groups
                .iter()
                .map(|(name, g)| format!("{name} {} queued {} running", g.queued, g.running))
                .collect();
            lines.push(format!(
                "groups active {}: {}",
                self.groups_active,
                counts.join(", ")
            ));
        }
        lines.push(format!(
            "{}, {}",
            rate("accepted", &self.accepted_per_hour),
            rate("finished", &self.finished_per_hour)
        ));
        if let Some(service) = self.service_rate_per_hour {
            let source = match self.service_rate_source {
                Source::Measured => "measured",
                Source::Nominal => "nominal",
            };
            lines.push(match self.offered_load {
                Some(load) => format!("service {service:.0}/h ({source}), offered load {load:.2}"),
                None => format!("service {service:.0}/h ({source})"),
            });
        }
        lines.push(spread("queue wait", &self.queue_wait_ms));
        lines.push(spread("run time", &self.run_ms));
        lines.join("\n")
    }
}
