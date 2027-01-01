use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

pub fn fold(rows: &[TripRow], from_ms: u64, bucket_ms: u64, count: usize) -> Vec<Bucket> {
    let mut journeys: BTreeMap<&str, Vec<&TripRow>> = BTreeMap::new();
    for row in rows {
        journeys.entry(&row.passenger).or_default().push(row);
    }
    for journey in journeys.values_mut() {
        journey.sort_by_key(|row| row.created_ms);
    }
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
            let last = journey[journey.len() - 1];
            let left = last.end.is_some_and(|end| {
                !matches!(
                    end,
                    TripEnd::Retried | TripEnd::Reclaimed | TripEnd::PinStopped
                )
            }) && last.ended_ms.is_some_and(|at| at < t);
            if journey[0].created_ms >= t || left {
                continue;
            }
            levels[0] += 1;
            let running = journey.iter().any(|row| {
                row.started_ms.is_some_and(|at| at < t) && row.ended_ms.is_none_or(|at| at >= t)
            });
            if running {
                levels[2] += 1;
                continue;
            }
            levels[1] += 1;
            let by_rule = journey
                .iter()
                .rev()
                .find(|row| row.created_ms < t)
                .is_some_and(|row| row.by_rule);
            levels[if by_rule { 4 } else { 3 }] += 1;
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
}

impl Load {
    pub fn render(&self) -> String {
        let duration = |ms: u64| match ms {
            0..=59_999 => format!("{}s", ms / 1000),
            60_000..=3_599_999 => format!("{}m", ms / 60_000),
            _ if ms % 3_600_000 < 60_000 => format!("{}h", ms / 3_600_000),
            _ => format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
        };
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
        let state = match self.state {
            State::Ok => "ok",
            State::Busy => "busy",
            State::Overloaded => "overloaded",
            State::Held => "held",
        };
        let mut lines = vec![match self.clear_ms {
            Some(ms) => format!("{state}, clears in {}", duration(ms)),
            None => state.to_string(),
        }];
        lines.push(format!(
            "queued {} ({} for room, {} by rule), running {}",
            self.queued, self.waiting_for_room, self.waiting_by_rule, self.running
        ));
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
