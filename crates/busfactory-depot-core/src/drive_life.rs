use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::io_attribution::DiskRate;

pub const WEEK_MS: u64 = 604_800_000;
pub const DAY_MS: u64 = 86_400_000;
pub const FULL_WEEKS_NEEDED: usize = 4;
pub const MIN_WEAR_PERCENT: u32 = 5;
pub const WARN_BELOW_YEARS: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DriveKind {
    Nvme,
    Ssd,
    Hdd,
    Virtual,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveReading {
    pub device: String,
    pub kind: DriveKind,
    pub model: Option<String>,
    pub read_bytes: Option<u64>,
    pub written_bytes: Option<u64>,
    pub read_ops: Option<u64>,
    pub write_ops: Option<u64>,
    pub wear_percent: Option<u32>,
    pub power_on_hours: Option<u64>,
    pub healthy: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Sample {
    pub at_ms: u64,
    pub read_bytes: u64,
    pub written_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RatingSource {
    Config,
    Table,
    Wear,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rated {
    pub tbw_tb: f64,
    pub source: RatingSource,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    Weekly,
    Lifetime,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outlook {
    Years {
        mean: f64,
        sd: Option<f64>,
        basis: Basis,
        rating: RatingSource,
    },
    NoWrites,
    PastRating,
    TooEarly,
    NoRating,
    HardDisk,
    NotAvailable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveLife {
    pub device: String,
    pub kind: DriveKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub read_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_ops: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_ops: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wear_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_on_hours: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating_tbw_tb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating_url: Option<String>,
    pub outlook: Outlook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<DiskRate>,
}

impl Eq for DriveLife {}

pub fn parse_smartctl(text: &str) -> Result<DriveReading, String> {
    unimplemented!("{text}")
}

pub fn choose_rating(configured_tbw_tb: Option<f64>, model: Option<&str>) -> Option<Rated> {
    unimplemented!("{configured_tbw_tb:?} {model:?}")
}

pub fn outlook(reading: &DriveReading, rated: Option<&Rated>, weekly_writes: &[u64]) -> Outlook {
    unimplemented!("{reading:?} {rated:?} {weekly_writes:?}")
}

pub fn weekly_writes(samples: &[Sample]) -> Vec<u64> {
    unimplemented!("{samples:?}")
}

pub fn assemble(
    reading: &DriveReading,
    rated: Option<&Rated>,
    weekly_writes: &[u64],
    read_at_ms: u64,
) -> DriveLife {
    unimplemented!("{reading:?} {rated:?} {weekly_writes:?} {read_at_ms}")
}

impl DriveLife {
    pub fn years_text(&self) -> String {
        unimplemented!()
    }

    pub fn warning(&self) -> Option<String> {
        unimplemented!()
    }

    pub fn describe(&self) -> String {
        unimplemented!()
    }
}
