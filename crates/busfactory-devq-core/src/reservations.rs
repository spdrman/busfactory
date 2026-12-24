use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::resources::format_bytes;

pub const MIN_SAMPLES: usize = 3;
pub const SUGGEST_MARGIN: f64 = 1.25;
pub const DEFAULT_DAYS: u32 = 7;
pub const MAX_DAYS: u32 = 90;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReservationSample {
    pub profile: Option<String>,
    pub image: String,
    pub command: String,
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
pub struct ClassReservation {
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
pub struct ReservationReport {
    pub days: u32,
    pub observed_at_ms: u64,
    pub jobs: u32,
    pub classes: Vec<ClassReservation>,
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

pub fn summarize(samples: &[ReservationSample]) -> Vec<ClassReservation> {
    let _ = samples;
    Vec::new()
}

impl ReservationReport {
    pub fn render(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "last {} days: {} jobs in {} classes",
            self.days,
            self.jobs,
            self.classes.len()
        )];
        lines.push(format!(
            "{:<40}  {:>4}  {:>9}  {:>9}  {:>9}  {:>9}  {:>6}  {:>6}  {:>9}",
            "CLASS", "N", "RESERVED", "ANON P50", "ANON P95", "ANON MAX", "CPU50", "CPU95", "SUGGEST"
        ));
        let bytes = |v: Option<u64>| v.map_or_else(|| "-".into(), format_bytes);
        let cores = |v: Option<u64>| v.map_or_else(|| "-".into(), |m| format!("{:.2}", m as f64 / 1000.0));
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
