use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::passenger::TripStatus;
use crate::resources::format_bytes;
use crate::seat_reservations::{SeatReservationSample, SUGGEST_MARGIN};
use crate::stats::percentile;
use crate::PassengerRequest;

pub const OVER_FACTOR: u64 = 2;
pub const DEFAULT_WARN_PERCENT: u32 = 30;
pub const MIN_JUDGED: usize = 5;
const WORST_ROWS: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Estimate {
    pub asked_memory_bytes: u64,
    pub asked_cpu_millicores: u64,
    pub peak_anon_bytes: Option<u64>,
    pub peak_memory_bytes: Option<u64>,
    pub used_cpu_millicores: Option<u64>,
    pub suggested_memory_bytes: Option<u64>,
    pub samples: u32,
    pub over_asked: bool,
}

pub fn suggested(anon_p95: u64) -> u64 {
    const ROUND: u64 = 64 << 20;
    ((anon_p95 as f64 * SUGGEST_MARGIN).ceil() as u64).div_ceil(ROUND) * ROUND
}

pub fn p95(peaks: &[u64]) -> Option<u64> {
    let mut sorted = peaks.to_vec();
    sorted.sort_unstable();
    (!sorted.is_empty()).then(|| percentile(&sorted, 95))
}

fn cores(millicores: u64) -> String {
    if millicores == 0 {
        return "n/a".into();
    }
    (millicores as f64 / 1000.0).to_string()
}

pub fn ask_line(
    class_peaks: &[u64],
    risky_floor: Option<u64>,
    asked_memory_bytes: u64,
) -> Option<String> {
    let class = p95(class_peaks).filter(|_| class_peaks.len() >= MIN_JUDGED)?;
    (asked_memory_bytes > OVER_FACTOR * class && risky_floor.is_none_or(|f| asked_memory_bytes > f))
        .then(|| {
            format!(
                "this profile usually needs about {}; you asked {}",
                format_bytes(lifted(class, risky_floor)),
                format_bytes(asked_memory_bytes)
            )
        })
}

fn lifted(class_p95: u64, risky_floor: Option<u64>) -> u64 {
    suggested(class_p95).max(risky_floor.map_or(0, suggested))
}

impl Estimate {
    pub fn of(
        request: &PassengerRequest,
        trip: &TripStatus,
        class_peaks: &[u64],
        risky_floor: Option<u64>,
    ) -> Option<Self> {
        if trip.peak_anon_bytes.is_none() && trip.peak_memory_bytes.is_none() {
            return None;
        }
        let class = p95(class_peaks).filter(|_| class_peaks.len() >= MIN_JUDGED);
        let asked_memory_bytes = request.resources.memory_bytes;
        let run_ms = trip
            .started_at_ms
            .zip(trip.finished_at_ms)
            .map_or(0, |(start, end)| end.saturating_sub(start));
        Some(Self {
            asked_memory_bytes,
            asked_cpu_millicores: request.resources.nano_cpus / 1_000_000,
            peak_anon_bytes: trip.peak_anon_bytes,
            peak_memory_bytes: trip.peak_memory_bytes,
            used_cpu_millicores: trip
                .cpu_usec
                .filter(|_| run_ms > 0)
                .map(|usec| usec / run_ms),
            suggested_memory_bytes: class.map(|p| lifted(p, risky_floor)),
            samples: u32::try_from(class_peaks.len()).unwrap_or(u32::MAX),
            over_asked: class.is_some_and(|p| {
                asked_memory_bytes > OVER_FACTOR * p
                    && risky_floor.is_none_or(|f| asked_memory_bytes > f)
            }),
        })
    }

    pub fn line(&self) -> String {
        let mut parts = vec![format!(
            "asked {} and {} cpu",
            format_bytes(self.asked_memory_bytes),
            cores(self.asked_cpu_millicores)
        )];
        if let Some(anon) = self.peak_anon_bytes {
            parts.push(format!("peak_anon {}", format_bytes(anon)));
        }
        if let Some(peak) = self.peak_memory_bytes {
            parts.push(format!(
                "peak_memory {} (includes cache)",
                format_bytes(peak)
            ));
        }
        if let Some(used) = self.used_cpu_millicores {
            parts.push(format!(
                "cpu used {:.2} of {}",
                used as f64 / 1000.0,
                cores(self.asked_cpu_millicores)
            ));
        }
        match self.suggested_memory_bytes {
            Some(wanted) => parts.push(format!("suggest {}", format_bytes(wanted))),
            None => parts.push(format!(
                "suggest: not enough runs yet ({} of {MIN_JUDGED})",
                self.samples
            )),
        }
        let mut line = parts.join(", ");
        if self.over_asked {
            line.push_str(&format!(
                "; asked over {OVER_FACTOR}x what passengers like this peaked at"
            ));
        }
        line
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstimateSample {
    pub class: Option<String>,
    pub submitter: Option<String>,
    pub asked_cpu_millicores: u64,
    pub risky: bool,
    pub seat: SeatReservationSample,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EstimateRow {
    pub profile: Option<String>,
    pub class: Option<String>,
    pub submitter: Option<String>,
    pub n: u32,
    pub over_asked: u32,
    pub asked_memory_bytes: u64,
    pub peak_anon_p95_bytes: Option<u64>,
    pub suggested_memory_bytes: Option<u64>,
    pub asked_cpu_millicores: u64,
    pub used_cpu_p50_millicores: Option<u64>,
    pub used_cpu_p95_millicores: Option<u64>,
    pub excess_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EstimatesReport {
    pub days: u32,
    pub observed_at_ms: u64,
    pub passengers: u32,
    pub judged: u32,
    pub over_asked: u32,
    pub over_asked_percent: u32,
    pub warn_percent: u32,
    pub rows: Vec<EstimateRow>,
    pub worst: Vec<EstimateRow>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub fn summarize(
    samples: &[EstimateSample],
    days: u32,
    observed_at_ms: u64,
    warn_percent: u32,
) -> EstimatesReport {
    let mut by_class: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    let mut floors: BTreeMap<&str, u64> = BTreeMap::new();
    for sample in samples {
        if sample.risky {
            let floor = floors.entry(&sample.seat.key).or_default();
            *floor = (*floor).max(sample.seat.limit_memory_bytes);
        } else if let Some(anon) = sample.seat.peak_anon_bytes {
            by_class.entry(&sample.seat.key).or_default().push(anon);
        }
    }
    let class_p95: BTreeMap<&str, u64> = by_class
        .iter()
        .filter(|(_, peaks)| peaks.len() >= MIN_JUDGED)
        .filter_map(|(key, peaks)| Some((*key, p95(peaks)?)))
        .collect();
    type Key = (Option<String>, Option<String>, Option<String>);
    let mut groups: BTreeMap<Key, Vec<&EstimateSample>> = BTreeMap::new();
    for sample in samples {
        groups
            .entry((
                sample.seat.profile.clone(),
                sample.class.clone(),
                sample.submitter.clone(),
            ))
            .or_default()
            .push(sample);
    }
    let (mut judged, mut over_total) = (0usize, 0usize);
    let mut rows: Vec<EstimateRow> = groups
        .into_iter()
        .map(|((profile, class, submitter), group)| {
            let mut over = 0usize;
            let mut excess = 0u64;
            for sample in group.iter().filter(|s| !s.risky) {
                let Some(limit) = class_p95.get(sample.seat.key.as_str()) else {
                    continue;
                };
                if sample.seat.peak_anon_bytes.is_none() {
                    continue;
                }
                judged += 1;
                let ask = sample.seat.limit_memory_bytes;
                let floor = floors.get(sample.seat.key.as_str()).copied();
                if ask > OVER_FACTOR * limit && floor.is_none_or(|f| ask > f) {
                    over += 1;
                    excess += sample.seat.limit_memory_bytes - limit;
                }
            }
            over_total += over;
            let peaks: Vec<u64> = group
                .iter()
                .filter(|s| !s.risky)
                .filter_map(|s| s.seat.peak_anon_bytes)
                .collect();
            let row_floor = group
                .iter()
                .filter_map(|s| floors.get(s.seat.key.as_str()).copied())
                .max();
            let mut used: Vec<u64> = group.iter().filter_map(|s| s.seat.cpu_millicores).collect();
            used.sort_unstable();
            let row_p95 = p95(&peaks);
            EstimateRow {
                profile,
                class,
                submitter,
                n: count(group.len()),
                over_asked: count(over),
                asked_memory_bytes: group
                    .iter()
                    .map(|s| s.seat.limit_memory_bytes)
                    .max()
                    .unwrap_or(0),
                peak_anon_p95_bytes: row_p95,
                suggested_memory_bytes: row_p95
                    .filter(|_| peaks.len() >= MIN_JUDGED)
                    .map(|p| lifted(p, row_floor)),
                asked_cpu_millicores: group
                    .iter()
                    .map(|s| s.asked_cpu_millicores)
                    .max()
                    .unwrap_or(0),
                used_cpu_p50_millicores: (!used.is_empty()).then(|| percentile(&used, 50)),
                used_cpu_p95_millicores: (!used.is_empty()).then(|| percentile(&used, 95)),
                excess_bytes: excess,
            }
        })
        .collect();
    rows.sort_by(|a, b| b.n.cmp(&a.n));
    let mut worst: Vec<EstimateRow> = rows.iter().filter(|r| r.over_asked > 0).cloned().collect();
    worst.sort_by(|a, b| b.excess_bytes.cmp(&a.excess_bytes));
    worst.truncate(WORST_ROWS);
    EstimatesReport {
        days,
        observed_at_ms,
        passengers: count(samples.len()),
        judged: count(judged),
        over_asked: count(over_total),
        over_asked_percent: if judged == 0 {
            0
        } else {
            count(over_total * 100 / judged)
        },
        warn_percent,
        rows,
        worst,
    }
}

fn label(row: &EstimateRow) -> String {
    let part = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
    format!(
        "{} {} {}",
        part(&row.profile),
        part(&row.class),
        part(&row.submitter)
    )
}

impl EstimatesReport {
    pub fn warning(&self) -> Option<String> {
        (self.judged > 0 && self.over_asked_percent > self.warn_percent).then(|| {
            format!(
                "{} of the last {} measured passengers ({}%) asked for over {OVER_FACTOR}x the anon P95 of their class, above the {}% limit (fleet.over_ask_warn_percent); busfactory depot estimates names who",
                self.over_asked, self.judged, self.over_asked_percent, self.warn_percent
            )
        })
    }

    pub fn render(&self) -> Vec<String> {
        let bytes = |v: Option<u64>| v.map_or_else(|| "-".into(), format_bytes);
        let cpu =
            |v: Option<u64>| v.map_or_else(|| "-".into(), |m| format!("{:.2}", m as f64 / 1000.0));
        let mut lines = vec![
            format!(
                "last {} days: {} passengers, {} judged, {} asked over {OVER_FACTOR}x the anon P95 of their class ({}%)",
                self.days, self.passengers, self.judged, self.over_asked, self.over_asked_percent
            ),
            "peak_anon is the memory a passenger held itself; peak_memory includes cache and only stands in for a run killed for memory, and killed or starved runs are never counted as over-asks; suggest is the class anon P95 plus 25%, rounded up, and never below a size that was killed".into(),
            format!(
                "{:<44}  {:>4}  {:>9}  {:>9}  {:>9}  {:>6}  {:>6}  {:>6}  {:>5}",
                "PROFILE CLASS SUBMITTER", "N", "ASKED", "ANON P95", "SUGGEST", "CPU ASK", "CPU50", "CPU95", "OVER"
            ),
        ];
        for row in &self.rows {
            lines.push(format!(
                "{:<44}  {:>4}  {:>9}  {:>9}  {:>9}  {:>6}  {:>6}  {:>6}  {:>5}",
                label(row),
                row.n,
                format_bytes(row.asked_memory_bytes),
                bytes(row.peak_anon_p95_bytes),
                bytes(row.suggested_memory_bytes),
                cores(row.asked_cpu_millicores),
                cpu(row.used_cpu_p50_millicores),
                cpu(row.used_cpu_p95_millicores),
                row.over_asked
            ));
        }
        if !self.worst.is_empty() {
            lines.push(format!("worst over-askers (asks over {OVER_FACTOR}x):"));
            for row in &self.worst {
                lines.push(format!(
                    "  {}: {} of {} asked {}, measured {}, {} over in all",
                    label(row),
                    row.over_asked,
                    row.n,
                    format_bytes(row.asked_memory_bytes),
                    bytes(row.peak_anon_p95_bytes),
                    format_bytes(row.excess_bytes)
                ));
            }
        }
        lines
    }
}
