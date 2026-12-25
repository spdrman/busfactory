use std::collections::HashMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::resources::format_bytes;

pub const MIN_SAMPLES: usize = 10;
pub const SUGGEST_MARGIN: f64 = 1.25;
pub const DEFAULT_DAYS: u32 = 7;
pub const MAX_DAYS: u32 = 90;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeatReservationSample {
    pub key: String,
    pub profile: Option<String>,
    pub image: String,
    pub command: String,
    pub limit_memory_bytes: u64,
    pub reserved_memory_bytes: u64,
    pub peak_anon_bytes: Option<u64>,
    pub cpu_millicores: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Distribution {
    pub p50: u64,
    pub p95: u64,
    pub max: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClassSeatReservation {
    pub profile: Option<String>,
    pub image: String,
    pub command: String,
    pub n: u32,
    pub reserved_memory_bytes: u64,
    pub peak_anon_bytes: Option<Distribution>,
    pub cpu_millicores: Option<Distribution>,
    pub suggested_reserve_memory_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeatReservationReport {
    pub days: u32,
    pub observed_at_ms: u64,
    pub passengers: u32,
    pub classes: Vec<ClassSeatReservation>,
}

pub fn percentile(sorted: &[u64], percent: usize) -> u64 {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

fn distribution(mut values: Vec<u64>) -> Option<Distribution> {
    values.sort_unstable();
    (!values.is_empty()).then(|| Distribution {
        p50: percentile(&values, 50),
        p95: percentile(&values, 95),
        max: values[values.len() - 1],
    })
}

pub fn summarize(samples: &[SeatReservationSample]) -> Vec<ClassSeatReservation> {
    let mut groups: Vec<Vec<&SeatReservationSample>> = Vec::new();
    let mut place: HashMap<&str, usize> = HashMap::new();
    for sample in samples {
        let at = *place.entry(&sample.key).or_insert(groups.len());
        if at == groups.len() {
            groups.push(Vec::new());
        }
        groups[at].push(sample);
    }
    let mut classes: Vec<ClassSeatReservation> = groups
        .iter()
        .map(|group| {
            let peaks: Vec<u64> = group.iter().filter_map(|s| s.peak_anon_bytes).collect();
            let cpu: Vec<u64> = group.iter().filter_map(|s| s.cpu_millicores).collect();
            let peak_anon_bytes = distribution(peaks.clone());
            ClassSeatReservation {
                profile: group[0].profile.clone(),
                image: group[0].image.clone(),
                command: group[0].command.clone(),
                n: u32::try_from(group.len()).unwrap_or(u32::MAX),
                reserved_memory_bytes: group[0].reserved_memory_bytes,
                suggested_reserve_memory_bytes: peak_anon_bytes
                    .filter(|_| peaks.len() >= MIN_SAMPLES)
                    .map(|d| (d.p95 as f64 * SUGGEST_MARGIN).ceil() as u64)
                    .filter(|wanted| *wanted < group[0].limit_memory_bytes),
                peak_anon_bytes,
                cpu_millicores: distribution(cpu),
            }
        })
        .collect();
    classes.sort_by(|a, b| b.n.cmp(&a.n));
    classes
}

impl SeatReservationReport {
    pub fn render(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "last {} days: {} passengers in {} classes",
            self.days,
            self.passengers,
            self.classes.len()
        )];
        lines.push(format!(
            "{:<40}  {:>4}  {:>9}  {:>9}  {:>9}  {:>9}  {:>6}  {:>6}  {:>9}",
            "CLASS",
            "N",
            "RESERVED",
            "ANON P50",
            "ANON P95",
            "ANON MAX",
            "CPU50",
            "CPU95",
            "SUGGEST"
        ));
        let bytes = |v: Option<u64>| v.map_or_else(|| "-".into(), format_bytes);
        let cores =
            |v: Option<u64>| v.map_or_else(|| "-".into(), |m| format!("{:.2}", m as f64 / 1000.0));
        for class in &self.classes {
            let name = format!(
                "{} {} {}",
                class.profile.as_deref().unwrap_or("-"),
                class.image,
                class.command
            );
            let anon = class.peak_anon_bytes;
            let cpu = class.cpu_millicores;
            lines.push(format!(
                "{:<40}  {:>4}  {:>9}  {:>9}  {:>9}  {:>9}  {:>6}  {:>6}  {:>9}",
                name,
                class.n,
                format_bytes(class.reserved_memory_bytes),
                bytes(anon.map(|d| d.p50)),
                bytes(anon.map(|d| d.p95)),
                bytes(anon.map(|d| d.max)),
                cores(cpu.map(|d| d.p50)),
                cores(cpu.map(|d| d.p95)),
                bytes(class.suggested_reserve_memory_bytes),
            ));
        }
        lines
    }
}
