use std::sync::OnceLock;

use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::io_attribution::DiskRate;

pub const WEEK_MS: u64 = 604_800_000;
pub const DAY_MS: u64 = 86_400_000;
pub const FULL_WEEKS_NEEDED: usize = 4;
pub const MIN_WEAR_PERCENT: u32 = 5;
pub const WARN_BELOW_YEARS: f64 = 1.0;

const MAX_WEEKS: u64 = 52;
const WEEKS_PER_YEAR: f64 = 365.25 / 7.0;
const HOURS_PER_WEEK: f64 = 168.0;
const NVME_UNIT_BYTES: u64 = 512_000;
const VIRTUAL_MARKS: [&str; 8] = [
    "QEMU",
    "VMware",
    "VBOX",
    "VirtualBox",
    "Virtual disk",
    "Msft Virtual",
    "Google PersistentDisk",
    "Amazon Elastic Block Store",
];
const LEFT_ATTRIBUTES: [&str; 6] = [
    "Wear_Leveling_Count",
    "Media_Wearout_Indicator",
    "SSD_Life_Left",
    "Percent_Lifetime_Remain",
    "Remaining_Lifetime_Perc",
    "Percent_Life_Remaining",
];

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

#[derive(Deserialize)]
struct Table {
    urls: Vec<String>,
    e: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    p: Vec<String>,
    tbw: f64,
    c: String,
    u: usize,
}

struct Compiled {
    patterns: Vec<Regex>,
    tbw_tb: f64,
    confidence: u8,
    url: String,
}

fn compiled() -> &'static Vec<Compiled> {
    static TABLE: OnceLock<Vec<Compiled>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let table: Table = serde_json::from_str(include_str!("../data/disk-ratings.json"))
            .expect("the shipped rating table is valid json");
        table
            .e
            .into_iter()
            .filter_map(|entry| {
                let patterns = entry
                    .p
                    .iter()
                    .map(|p| Regex::new(p))
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                Some(Compiled {
                    patterns,
                    tbw_tb: entry.tbw,
                    confidence: match entry.c.as_str() {
                        "h" => 2,
                        "m" => 1,
                        _ => 0,
                    },
                    url: table.urls.get(entry.u)?.clone(),
                })
            })
            .collect()
    })
}

fn attribute<'a>(table: &'a [Value], name: &str) -> Option<&'a Value> {
    table.iter().find(|a| a["name"].as_str() == Some(name))
}

fn raw(attribute: &Value) -> Option<u64> {
    attribute["raw"]["value"].as_u64()
}

fn counted(table: &[Value], names: &[(&str, u64)]) -> Option<u64> {
    names
        .iter()
        .find_map(|(name, unit)| raw(attribute(table, name)?)?.checked_mul(*unit))
}

fn is_virtual(device: &str, doc: &Value) -> bool {
    let said: String = [
        "model_name",
        "vendor",
        "product",
        "scsi_vendor",
        "scsi_product",
        "scsi_model_name",
    ]
    .iter()
    .filter_map(|key| doc[key].as_str())
    .collect::<Vec<_>>()
    .join(" ");
    device.starts_with("vd")
        || device.starts_with("xvd")
        || doc["scsi_transport_protocol"]["name"].as_str() == Some("iSCSI")
        || VIRTUAL_MARKS.iter().any(|mark| said.contains(mark))
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

pub fn parse_smartctl(text: &str) -> Result<DriveReading, String> {
    let doc: Value =
        serde_json::from_str(text).map_err(|e| format!("not smartctl json output: {e}"))?;
    let name = doc["device"]["name"]
        .as_str()
        .ok_or("the smartctl output names no device")?;
    let device = clean(name.strip_prefix("/dev/").unwrap_or(name));
    let model = ["model_name", "scsi_model_name", "product"]
        .iter()
        .find_map(|key| doc[key].as_str())
        .map(clean);
    let healthy = doc["smart_status"]["passed"].as_bool();
    let nothing = |kind| DriveReading {
        device: device.clone(),
        kind,
        model: model.clone(),
        read_bytes: None,
        written_bytes: None,
        read_ops: None,
        write_ops: None,
        wear_percent: None,
        power_on_hours: None,
        healthy: None,
    };
    if is_virtual(&device, &doc) {
        return Ok(nothing(DriveKind::Virtual));
    }
    let hours = doc["power_on_time"]["hours"].as_u64();
    if let Some(log) = doc["nvme_smart_health_information_log"].as_object() {
        let units = |key: &str| {
            log.get(key)
                .and_then(Value::as_u64)
                .and_then(|n| n.checked_mul(NVME_UNIT_BYTES))
        };
        return Ok(DriveReading {
            read_bytes: units("data_units_read"),
            written_bytes: units("data_units_written"),
            read_ops: log.get("host_reads").and_then(Value::as_u64),
            write_ops: log.get("host_writes").and_then(Value::as_u64),
            wear_percent: log
                .get("percentage_used")
                .and_then(Value::as_u64)
                .and_then(|p| u32::try_from(p).ok()),
            power_on_hours: log.get("power_on_hours").and_then(Value::as_u64).or(hours),
            healthy,
            ..nothing(DriveKind::Nvme)
        });
    }
    let rotating = doc["rotation_rate"].as_u64().is_some_and(|rpm| rpm > 0);
    let kind = if rotating {
        DriveKind::Hdd
    } else {
        DriveKind::Ssd
    };
    let table: &[Value] = doc["ata_smart_attributes"]["table"]
        .as_array()
        .map_or(&[], Vec::as_slice);
    let block = doc["logical_block_size"].as_u64().unwrap_or(512);
    let wear = (!rotating)
        .then(|| {
            LEFT_ATTRIBUTES
                .iter()
                .find_map(|name| attribute(table, name)?["value"].as_u64())
                .map(|left| 100u64.saturating_sub(left))
                .or_else(|| raw(attribute(table, "Perc_Rated_Life_Used")?))
        })
        .flatten()
        .and_then(|used| u32::try_from(used).ok());
    Ok(DriveReading {
        read_bytes: counted(
            table,
            &[
                ("Total_LBAs_Read", block),
                ("Total_Host_Sector_Read", block),
                ("Host_Reads_32MiB", 32 << 20),
                ("Lifetime_Reads_GiB", 1 << 30),
                ("Host_Reads_GiB", 1 << 30),
                ("Host_Reads_MiB", 1 << 20),
            ],
        ),
        written_bytes: counted(
            table,
            &[
                ("Total_LBAs_Written", block),
                ("Total_Host_Sector_Write", block),
                ("Host_Writes_32MiB", 32 << 20),
                ("Lifetime_Writes_GiB", 1 << 30),
                ("Host_Writes_GiB", 1 << 30),
                ("Host_Writes_MiB", 1 << 20),
            ],
        ),
        wear_percent: wear,
        power_on_hours: hours.or_else(|| raw(attribute(table, "Power_On_Hours")?)),
        healthy,
        ..nothing(kind)
    })
}

pub fn choose_rating(configured_tbw_tb: Option<f64>, model: Option<&str>) -> Option<Rated> {
    if let Some(tbw_tb) = configured_tbw_tb {
        return Some(Rated {
            tbw_tb,
            source: RatingSource::Config,
            url: None,
        });
    }
    let model = model?;
    let found = compiled()
        .iter()
        .filter(|entry| entry.patterns.iter().any(|p| p.is_match(model)))
        .max_by_key(|entry| entry.confidence)?;
    Some(Rated {
        tbw_tb: found.tbw_tb,
        source: RatingSource::Table,
        url: Some(found.url.clone()),
    })
}

pub fn outlook(reading: &DriveReading, rated: Option<&Rated>, weekly_writes: &[u64]) -> Outlook {
    match reading.kind {
        DriveKind::Virtual => return Outlook::NotAvailable,
        DriveKind::Hdd => return Outlook::HardDisk,
        DriveKind::Nvme | DriveKind::Ssd => {}
    }
    let Some(written) = reading.written_bytes else {
        return Outlook::NotAvailable;
    };
    if written == 0 {
        return Outlook::NoWrites;
    }
    let written = written as f64;
    let (total, source) = match (rated, reading.wear_percent) {
        (Some(rated), _) => (rated.tbw_tb * 1e12, rated.source),
        (None, Some(wear)) if wear >= MIN_WEAR_PERCENT => {
            (written * 100.0 / f64::from(wear), RatingSource::Wear)
        }
        (None, Some(_)) => return Outlook::TooEarly,
        (None, None) => return Outlook::NoRating,
    };
    let left = total - written;
    if left <= 0.0 {
        return Outlook::PastRating;
    }
    let (per_week, spread, basis) = if weekly_writes.len() >= FULL_WEEKS_NEEDED {
        let n = weekly_writes.len() as f64;
        let mean = weekly_writes.iter().map(|w| *w as f64).sum::<f64>() / n;
        let variance = weekly_writes
            .iter()
            .map(|w| (*w as f64 - mean).powi(2))
            .sum::<f64>()
            / (n - 1.0);
        (mean, Some(variance.sqrt()), Basis::Weekly)
    } else {
        let Some(hours) = reading.power_on_hours.filter(|h| *h > 0) else {
            return Outlook::NotAvailable;
        };
        (
            written / (hours as f64 / HOURS_PER_WEEK),
            None,
            Basis::Lifetime,
        )
    };
    if per_week <= 0.0 {
        return Outlook::NoWrites;
    }
    let mean = left / per_week / WEEKS_PER_YEAR;
    Outlook::Years {
        mean,
        sd: spread.map(|spread| mean * spread / per_week),
        basis,
        rating: source,
    }
}

pub fn weekly_writes(samples: &[Sample]) -> Vec<u64> {
    let from = samples
        .windows(2)
        .rposition(|pair| pair[1].written_bytes < pair[0].written_bytes)
        .map_or(0, |at| at + 1);
    let history = &samples[from..];
    let (Some(first), Some(last)) = (history.first(), history.last()) else {
        return Vec::new();
    };
    let written_at = |at_ms: u64| {
        history
            .iter()
            .rev()
            .find(|s| s.at_ms <= at_ms)
            .map_or(0, |s| s.written_bytes)
    };
    let mut weeks: Vec<u64> = (1..=MAX_WEEKS)
        .map_while(|back| {
            let begin = last.at_ms.checked_sub(back * WEEK_MS)?;
            let end = last.at_ms - (back - 1) * WEEK_MS;
            (begin >= first.at_ms).then(|| written_at(end).saturating_sub(written_at(begin)))
        })
        .collect();
    weeks.reverse();
    weeks
}

pub fn assemble(
    reading: &DriveReading,
    rated: Option<&Rated>,
    weekly_writes: &[u64],
    read_at_ms: u64,
) -> DriveLife {
    DriveLife {
        device: reading.device.clone(),
        kind: reading.kind,
        model: reading.model.clone(),
        read_at_ms,
        read_bytes: reading.read_bytes,
        written_bytes: reading.written_bytes,
        read_ops: reading.read_ops,
        write_ops: reading.write_ops,
        wear_percent: reading.wear_percent,
        power_on_hours: reading.power_on_hours,
        healthy: reading.healthy,
        rating_tbw_tb: rated.map(|r| r.tbw_tb),
        rating_url: rated.and_then(|r| r.url.clone()),
        outlook: outlook(reading, rated, weekly_writes),
        rate: None,
    }
}

impl DriveLife {
    pub fn years_text(&self) -> String {
        match &self.outlook {
            Outlook::Years {
                mean, sd: Some(sd), ..
            } => format!("{mean:.1} ± {sd:.1} years"),
            Outlook::Years {
                mean,
                sd: None,
                basis: Basis::Lifetime,
                ..
            } => format!("{mean:.1} years (lifetime average, no deviation yet)"),
            Outlook::Years { mean, sd: None, .. } => format!("{mean:.1} years"),
            Outlook::NoWrites => "no writes yet".to_owned(),
            Outlook::PastRating => "past its rated writes".to_owned(),
            Outlook::TooEarly => "too early to say, under 5% wear and no rating".to_owned(),
            Outlook::NoRating => "no rating for this model".to_owned(),
            Outlook::HardDisk => "no years for a hard disk".to_owned(),
            Outlook::NotAvailable => "not available".to_owned(),
        }
    }

    pub fn warning(&self) -> Option<String> {
        let mut why = Vec::new();
        if self.healthy == Some(false) {
            why.push("failing health check".to_owned());
        }
        match &self.outlook {
            Outlook::Years { mean, .. } if *mean < WARN_BELOW_YEARS => {
                why.push(format!("less than a year left ({mean:.1} years)"));
            }
            Outlook::PastRating => why.push("past its rated writes".to_owned()),
            _ => {}
        }
        (!why.is_empty()).then(|| why.join("; "))
    }

    pub fn describe(&self) -> String {
        let tb = |bytes: u64| format!("{:.1} TB", bytes as f64 / 1e12);
        let kind = match self.kind {
            DriveKind::Nvme => "NVMe",
            DriveKind::Ssd => "SSD",
            DriveKind::Hdd => "HDD",
            DriveKind::Virtual => "virtual",
        };
        let mut parts = vec![self.device.clone(), kind.to_owned()];
        if let Some(bytes) = self.written_bytes {
            parts.push(format!("written {}", tb(bytes)));
        }
        if let Some(bytes) = self.read_bytes {
            parts.push(format!("read {}", tb(bytes)));
        }
        if let Some(wear) = self.wear_percent {
            parts.push(format!("wear {wear}%"));
        }
        if let Some(hours) = self.power_on_hours {
            parts.push(format!("{hours} h"));
        }
        match self.healthy {
            Some(true) => parts.push("health ok".to_owned()),
            Some(false) => parts.push("health FAILING".to_owned()),
            None => {}
        }
        parts.push(self.years_text());
        parts.join("  ")
    }
}

pub fn prometheus_lines(bus: &str, drives: &[DriveLife]) -> Vec<String> {
    let mut lines = Vec::new();
    for drive in drives.iter().filter(|d| d.kind != DriveKind::Virtual) {
        let label = format!(
            "{{bus=\"{}\",device=\"{}\"}}",
            crate::api::label(bus),
            crate::api::label(&drive.device)
        );
        let mut put = |name: &str, value: String| lines.push(format!("{name}{label} {value}"));
        let counters = [
            ("depot_drive_read_bytes_total", drive.read_bytes),
            ("depot_drive_written_bytes_total", drive.written_bytes),
            ("depot_drive_read_ops_total", drive.read_ops),
            ("depot_drive_write_ops_total", drive.write_ops),
            ("depot_drive_power_on_hours", drive.power_on_hours),
        ];
        for (name, value) in counters {
            if let Some(value) = value {
                put(name, value.to_string());
            }
        }
        if let Some(wear) = drive.wear_percent {
            put("depot_drive_wear_percent", wear.to_string());
        }
        if let Some(healthy) = drive.healthy {
            put("depot_drive_healthy", u8::from(healthy).to_string());
        }
        if let Outlook::Years { mean, sd, .. } = &drive.outlook {
            put("depot_drive_years_left", mean.to_string());
            if let Some(sd) = sd {
                put("depot_drive_years_left_sd", sd.to_string());
            }
        }
        put(
            "depot_drive_warning",
            u8::from(drive.warning().is_some()).to_string(),
        );
        if let Some(rate) = &drive.rate {
            put(
                "depot_drive_read_bytes_per_second",
                rate.read_bytes_per_s.to_string(),
            );
            put(
                "depot_drive_write_bytes_per_second",
                rate.write_bytes_per_s.to_string(),
            );
            put(
                "depot_drive_read_ops_per_second",
                rate.read_ops_per_s.to_string(),
            );
            put(
                "depot_drive_write_ops_per_second",
                rate.write_ops_per_s.to_string(),
            );
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_in_the_shipped_table_compiles_and_has_a_source() {
        let table: Table = serde_json::from_str(include_str!("../data/disk-ratings.json")).unwrap();
        assert_eq!(compiled().len(), table.e.len());
        assert!(table
            .e
            .iter()
            .all(|e| e.u < table.urls.len() && e.tbw > 0.0));
    }
}
