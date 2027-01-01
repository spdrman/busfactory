use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};

use crate::api::Standing;
use crate::config::Queue;
use crate::resources::{format_bytes, ResourceRequest};

/// `linux/amd64` is qualified first; `linux/arm64` is accepted but not qualified yet.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    #[default]
    Amd64,
    Arm64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::Amd64 => "amd64",
            Arch::Arm64 => "arm64",
        }
    }
}

impl std::str::FromStr for Arch {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "amd64" => Ok(Arch::Amd64),
            "arm64" => Ok(Arch::Arm64),
            other => Err(format!("platform {other:?} is not amd64 or arm64")),
        }
    }
}

/// Passengers run in Linux containers only, so the platform is the CPU architecture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Platform {
    pub arch: Arch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Ready,
    Draining,
    Down,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusLoad {
    pub cpu_pct: u32,
    pub io_pct: u32,
    pub memory_pct: u32,
    pub load1_x100: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_busy_pct: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadReport {
    #[serde(flatten)]
    pub load: BusLoad,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_available_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_disk_free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_disk_total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<GpuProbe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<Hardware>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_top: Option<crate::io_attribution::IoTop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disk_rates: Vec<crate::io_attribution::DiskRate>,
}

impl BusLoad {
    pub fn busy_between(before: &str, after: &str) -> Option<u32> {
        let totals = |text: &str| -> Option<(u64, u64)> {
            let line = text.lines().find(|l| l.starts_with("cpu "))?;
            let ticks = line
                .split_whitespace()
                .skip(1)
                .take(8)
                .map(|field| field.parse::<u64>().ok())
                .collect::<Option<Vec<_>>>()?;
            (ticks.len() >= 4).then(|| {
                (
                    ticks.iter().sum(),
                    ticks[3] + ticks.get(4).copied().unwrap_or(0),
                )
            })
        };
        let (total_before, idle_before) = totals(before)?;
        let (total_after, idle_after) = totals(after)?;
        let total = total_after.checked_sub(total_before).filter(|t| *t > 0)?;
        let idle = idle_after.saturating_sub(idle_before).min(total);
        Some(((total - idle) * 100 + total / 2).div_euclid(total) as u32)
    }

    pub fn from_proc(cpu: &str, io: &str, memory: &str, loadavg: &str) -> Option<Self> {
        let some_avg10 = |text: &str| -> Option<u32> {
            let line = text.lines().find(|l| l.starts_with("some "))?;
            let value = line
                .split_whitespace()
                .find_map(|field| field.strip_prefix("avg10="))?;
            let percent: f64 = value.parse().ok()?;
            (percent.is_finite() && percent >= 0.0).then(|| percent.round() as u32)
        };
        let load1: f64 = loadavg.split_whitespace().next()?.parse().ok()?;
        (load1.is_finite() && load1 >= 0.0).then_some(())?;
        Some(Self {
            cpu_pct: some_avg10(cpu)?,
            io_pct: some_avg10(io)?,
            memory_pct: some_avg10(memory)?,
            load1_x100: (load1 * 100.0).round() as u32,
            cpu_busy_pct: None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusInfo {
    pub id: String,
    pub hostname: String,
    pub platform: Platform,
    /// Carries the fleet's opt-in bus label.
    pub eligible: bool,
    #[serde(default)]
    pub ineligible_reasons: Vec<String>,
    pub availability: Availability,
    /// What Docker advertises for the bus.
    pub total: ResourceRequest,
    /// Declared seat reservations of the tasks placed on it, never measured use. `None` is unknown.
    pub reserved: Option<ResourceRequest>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclusive: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<Hardware>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<DeclaredBus>,
    #[serde(default, skip_serializing_if = "Gpus::is_none")]
    pub gpus: Gpus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<DiskInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<BusLoad>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<ResourceRequest>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hosts_coordinator: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_cache_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<BusQueue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lent_to: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusQueue {
    pub queue: String,
    pub standing: Standing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lent_by: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hardware {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<CpuInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuCard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub storage: Vec<StorageDevice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub virtualized: bool,
}

impl Hardware {
    pub fn threads(&self) -> Option<u32> {
        self.cpu.as_ref().and_then(|cpu| cpu.threads)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EngineInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeclaredBus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_slots: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_volume: Option<String>,
    #[serde(default)]
    pub engine_tunnel: bool,
    #[serde(default)]
    pub gpus: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CpuInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mt_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots_used: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GpuCard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    Nvme,
    Ssd,
    Hdd,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StorageDevice {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StorageKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiskInfo {
    pub budget: Option<u64>,
    pub reserved: u64,
    pub free: Option<u64>,
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_free: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_total: Option<u64>,
}

impl DiskInfo {
    pub fn host_below_floor(&self, percent: u8, bytes: u64) -> Option<String> {
        let (free, total) = (self.host_free?, self.host_total?);
        let low = free < bytes || u128::from(free) * 100 < u128::from(total) * u128::from(percent);
        low.then(|| {
            format!(
                "host volume below the free-space floor: {} free of {} (floor {percent}% or {})",
                format_bytes(free),
                format_bytes(total),
                format_bytes(bytes)
            )
        })
    }

    pub fn shortfall(&self, percent: u8, bytes: u64) -> u64 {
        let (Some(free), Some(total)) = (self.free, self.total) else {
            return 0;
        };
        let wanted = u128::from(total) * u128::from(percent) / 100;
        let wanted = u64::try_from(wanted).unwrap_or(u64::MAX).max(bytes);
        wanted.saturating_sub(free)
    }

    pub fn below_floor(&self, percent: u8, bytes: u64) -> Option<String> {
        let (free, total) = (self.free?, self.total?);
        let low = free < bytes || u128::from(free) * 100 < u128::from(total) * u128::from(percent);
        low.then(|| {
            format!(
                "disk below the free-space floor: {} free of {} (floor {percent}% or {})",
                format_bytes(free),
                format_bytes(total),
                format_bytes(bytes)
            )
        })
    }
}

pub fn disk_from_labels(labels: &std::collections::HashMap<String, String>) -> Option<DiskInfo> {
    let read = |key: &str| labels.get(key).and_then(|v| v.parse::<u64>().ok());
    let (free, total) = (read("depot.disk_free"), read("depot.disk_total"));
    (free.is_some() || total.is_some()).then(|| DiskInfo {
        free,
        total,
        ..DiskInfo::default()
    })
}

pub fn availability_reason(
    spec: Option<&str>,
    labels: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let default = match spec {
        Some("drain") => "drained",
        Some("pause") => "paused",
        _ => return None,
    };
    Some(
        labels
            .get("depot.reason")
            .map_or(default, String::as_str)
            .to_string(),
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Gpus {
    pub total: u32,
    pub reserved: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unhealthy: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GpuProbe {
    pub cards: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
}

pub fn parse_cards(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with("GPU "))
        .filter_map(|line| {
            let rest = &line[line.find("(UUID: ")? + "(UUID: ".len()..];
            Some(rest[..rest.find(')')?].to_string())
        })
        .collect()
}

impl GpuProbe {
    pub fn from_query(output: Result<String, String>, expected: u32) -> Self {
        match output {
            Err(error) => Self {
                cards: Vec::new(),
                error: Some(error),
            },
            Ok(text) => {
                let cards = parse_cards(&text);
                let error = (cards.len() < expected as usize)
                    .then(|| format!("the card query listed {} of {expected} cards", cards.len()));
                Self { cards, error }
            }
        }
    }
}

impl Gpus {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

pub fn lender_of<'a>(
    queues: &'a BTreeMap<String, Queue>,
    bus: &BusInfo,
    borrower: &str,
) -> Option<(&'a str, &'a Queue)> {
    if bus.serves(queues, borrower) {
        return None;
    }
    queues
        .iter()
        .find(|(name, queue)| {
            name.as_str() != borrower
                && queue.lend_to.iter().any(|b| b == borrower)
                && bus.serves(queues, name)
        })
        .map(|(name, queue)| (name.as_str(), queue))
}

impl BusInfo {
    pub fn display_name(&self) -> &str {
        self.host.as_deref().unwrap_or(&self.hostname)
    }

    pub fn serves(&self, queues: &BTreeMap<String, Queue>, name: &str) -> bool {
        let named = |queue: &Queue| {
            let names = [
                self.hostname.as_str(),
                self.id.as_str(),
                self.display_name(),
            ];
            queue
                .buses
                .iter()
                .any(|bus| names.iter().any(|n| n.eq_ignore_ascii_case(bus)))
        };
        match queues.get(name) {
            Some(queue) if named(queue) => true,
            _ => name == "default" && !queues.values().any(named),
        }
    }

    pub fn standing_in(
        &self,
        queues: &BTreeMap<String, Queue>,
        name: &str,
        busy: &BTreeSet<String>,
    ) -> Option<(Standing, Option<String>)> {
        if self.serves(queues, name) {
            return Some((Standing::Member, None));
        }
        lender_of(queues, self, name).map(|(lender, _)| {
            let open = self.availability == Availability::Ready && !busy.contains(lender);
            let standing = if open { Standing::Lent } else { Standing::Kept };
            (standing, Some(lender.to_string()))
        })
    }

    pub fn bound(&self) -> Option<String> {
        let held = self.reserved?;
        let percent = |held: u64, total: u64| {
            (total > 0).then(|| (held as f64 * 100.0 / total as f64).round() as u64)
        };
        let cpu = percent(held.nano_cpus, self.total.nano_cpus)?;
        let mem = percent(held.memory_bytes, self.total.memory_bytes)?;
        let (tight, tight_pct, slack_name, slack_pct) = if mem >= cpu {
            ("memory", mem, "cpu", cpu)
        } else {
            ("cpu", cpu, "mem", mem)
        };
        let tight_name = if tight == "memory" { "mem" } else { "cpu" };
        (tight_pct >= 80 && tight_pct - slack_pct >= 30)
            .then(|| format!("{tight}-bound: {tight_pct}% {tight_name}, {slack_pct}% {slack_name}"))
    }

    /// Could this bus hold the passenger if it were otherwise empty?
    pub fn could_fit(
        &self,
        want: &ResourceRequest,
        platform: Platform,
        requires: &[String],
        gpus: u32,
    ) -> bool {
        self.eligible && self.could_hold(want, platform, requires, gpus)
    }

    pub fn could_hold(
        &self,
        want: &ResourceRequest,
        platform: Platform,
        requires: &[String],
        gpus: u32,
    ) -> bool {
        self.platform == platform
            && want.fits(&self.total)
            && self.gpus.total >= gpus
            && self.missing(requires).next().is_none()
            && self.exclusive.iter().all(|e| requires.contains(e))
    }

    pub fn missing<'a>(&'a self, requires: &'a [String]) -> impl Iterator<Item = &'a String> {
        requires.iter().filter(|r| !self.carries(r))
    }

    pub fn carries(&self, label: &str) -> bool {
        use crate::request::{slug, BUS_LABEL, CPU_LABEL, DRIVER_LABEL};
        self.labels.iter().any(|l| l == label)
            || label
                .strip_prefix(DRIVER_LABEL)
                .is_some_and(|driver| self.driver.as_deref() == Some(driver))
            || label.strip_prefix(CPU_LABEL).is_some_and(|wanted| {
                self.hardware
                    .as_ref()
                    .and_then(|h| h.cpu.as_ref()?.model.as_deref())
                    .is_some_and(|model| slug(model).contains(wanted))
            })
            || label.strip_prefix(BUS_LABEL).is_some_and(|name| {
                [
                    self.id.as_str(),
                    self.hostname.as_str(),
                    self.display_name(),
                ]
                .iter()
                .any(|own| slug(own) == name)
            })
    }
}
