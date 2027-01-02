//! The TOML configuration (spec section 6), shared by the coordinator and the clients.
//!
//! Precedence: command line flags, then the file `DEPOT_CONFIG` names, then the file in the user's
//! config directory, then the built-in defaults. A flag overrides the one value it names.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::bus::{Arch, BusInfo, BusLoad, Platform};
use crate::client::DepotClient;
use crate::driver::MAX_FLEET_NAME;
use crate::error::{DepotError, ErrorCode};
use crate::id::TicketId;
use crate::request::{
    is_label, is_name, Alternative, ParcelPattern, PassengerRequest, Priority, BUS_LABEL,
    CPU_LABEL, DEFAULT_PIDS_LIMIT, DRIVER_LABEL,
};
use crate::resources::{
    format_bytes, format_cpu, format_memory, parse_bytes, parse_cpu, ResourceRequest, NANOS_PER_CPU,
};

pub const CONFIG_ENV: &str = "DEPOT_CONFIG";
/// The image alias used when neither a flag nor a profile names one.
pub const DEFAULT_IMAGE: &str = "rust";
/// The execution timeout used when neither a flag nor a profile gives one.
pub const DEFAULT_EXECUTION_TIMEOUT_SECONDS: u64 = 1800;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DepotConfig {
    pub fleet: Fleet,
    pub server: Server,
    pub client: Client,
    pub limits: Limits,
    pub cleanup: Cleanup,
    pub cache: Cache,
    /// Added to the built-in profiles; the same name replaces one.
    pub profiles: BTreeMap<String, Profile>,
    pub images: BTreeMap<String, Image>,
    pub coordinators: BTreeMap<String, Client>,
    #[serde(skip)]
    pub source: Option<PathBuf>,
    #[serde(skip)]
    pub chosen: Option<String>,
    pub buses: BTreeMap<String, Bus>,
    pub disk_groups: BTreeMap<String, DiskGroup>,
    pub queues: BTreeMap<String, Queue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Queue {
    pub buses: Vec<String>,
    pub labels: Vec<String>,
    pub priority: u32,
    pub max_cpu: Option<String>,
    pub max_memory: Option<String>,
    pub max_running: u32,
    pub max_running_per_bus: u32,
    pub max_unfinished: u32,
    pub max_unfinished_per_project: u32,
    pub submitters: Vec<String>,
    pub requires: Vec<String>,
    pub lend_to: Vec<String>,
    pub reclaim_grace_seconds: u64,
    pub settle_seconds: u64,
}

pub fn asked_labels(
    queues: &BTreeMap<String, Queue>,
    name: &str,
    requires: &[String],
) -> Vec<String> {
    let mut asked = requires.to_vec();
    for label in queues.get(name).map_or(&[][..], |q| q.requires.as_slice()) {
        if !asked.contains(label) {
            asked.push(label.clone());
        }
    }
    asked
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            buses: Vec::new(),
            labels: Vec::new(),
            priority: 50,
            max_cpu: None,
            max_memory: None,
            max_running: 0,
            max_running_per_bus: 0,
            max_unfinished: 0,
            max_unfinished_per_project: 0,
            submitters: Vec::new(),
            requires: Vec::new(),
            lend_to: Vec::new(),
            reclaim_grace_seconds: 120,
            settle_seconds: 30,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskGroup {
    pub disk_slots: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskSlots {
    Count(u32),
    Auto,
}

impl Serialize for DiskSlots {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Count(n) => serializer.serialize_u32(*n),
            Self::Auto => serializer.serialize_str("auto"),
        }
    }
}

impl<'de> Deserialize<'de> for DiskSlots {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Count(u32),
            Word(String),
        }
        match Written::deserialize(deserializer)? {
            Written::Count(n) => Ok(Self::Count(n)),
            Written::Word(word) if word == "auto" => Ok(Self::Auto),
            Written::Word(word) => Err(serde::de::Error::custom(format!(
                "disk_slots {word:?} must be a whole number or \"auto\""
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskUse {
    #[default]
    Heavy,
    Light,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reloaded {
    pub config: DepotConfig,
    pub changed: Vec<String>,
    pub restart_needed: Vec<String>,
}

fn differing(
    path: String,
    old: &serde_json::Value,
    new: &serde_json::Value,
    out: &mut Vec<String>,
) {
    use serde_json::Value;
    if old == new {
        return;
    }
    if old.is_object() || new.is_object() {
        let empty = serde_json::Map::new();
        let a = old.as_object().unwrap_or(&empty);
        let b = new.as_object().unwrap_or(&empty);
        let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
        for key in keys {
            let child = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            differing(
                child,
                a.get(key).unwrap_or(&Value::Null),
                b.get(key).unwrap_or(&Value::Null),
                out,
            );
        }
    } else {
        out.push(path);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Control,
    Bus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bus {
    pub role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    pub labels: Vec<String>,
    pub exclusive: Vec<String>,
    pub disk: Option<String>,
    pub gpus: u32,
    pub work_volume: Option<BTreeMap<String, String>>,
    pub disk_slots: Option<DiskSlots>,
    pub disk_group: Option<String>,
    pub drive_counters: bool,
    pub drive_tbw: BTreeMap<String, f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeriveReserve {
    #[default]
    Suggest,
    Apply,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fleet {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// `key=value` a bus needs to take passengers.
    pub node_label: String,
    pub bus_engines: BTreeMap<String, String>,
    pub max_outstanding_services: u32,
    pub max_accepted_passengers: u32,
    pub expected_buses: Vec<String>,
    pub restore_label: bool,
    pub label_drift_grace_seconds: u64,
    pub max_passengers_per_project: u32,
    pub max_memory_overcommit: f64,
    pub derive_reserve: DeriveReserve,
    pub manager_takes_passengers: bool,
    pub max_cpu_pressure: u32,
    pub max_io_pressure: u32,
    pub max_memory_pressure: u32,
    pub placement_io_weight: f64,
    pub placement_cpu_weight: f64,
    pub unreported_max_passengers: Option<u32>,
    pub arch_share: BTreeMap<Arch, f64>,
    pub io_attribution_percent: u32,
    pub io_attribution_minutes: u64,
    pub smartctl_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overload_clear_seconds: Option<u64>,
    pub pins: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_after_seconds: Option<u64>,
    pub pin_stop_margin_seconds: u64,
    pub pin_bus_gone_seconds: u64,
    pub pin_drain_after_seconds: u64,
    pub pin_move_gain_seconds: u64,
    pub over_ask_warn_percent: u32,
    pub estimate_boarding: bool,
    pub estimate_overrun_share: f64,
    pub estimate_trust_window: u32,
    pub estimate_suspend_hours: u64,
}

impl Fleet {
    pub fn holds_back(&self, load: &BusLoad, threads: Option<u32>) -> Option<String> {
        let pressure = |what: &str, now: u32, limit: u32| {
            (now > limit).then(|| format!("{what} pressure {now}%"))
        };
        let cpu = match (load.cpu_busy_pct, threads) {
            (Some(busy), _) => (busy > self.max_cpu_pressure)
                .then(|| format!("cpu {busy}% busy, pressure {}%", load.cpu_pct)),
            (None, Some(threads)) => (load.cpu_pct > self.max_cpu_pressure
                && load.load1_x100 >= threads.saturating_mul(100))
            .then(|| {
                format!(
                    "cpu pressure {}%, load {:.2} on {threads} threads",
                    load.cpu_pct,
                    f64::from(load.load1_x100) / 100.0
                )
            }),
            (None, None) => None,
        };
        pressure("io", load.io_pct, self.max_io_pressure)
            .or(cpu)
            .or_else(|| pressure("memory", load.memory_pct, self.max_memory_pressure))
    }
}

impl Default for Fleet {
    fn default() -> Self {
        Self {
            name: "local".into(),
            driver: None,
            node_label: "depot.enabled=true".into(),
            bus_engines: BTreeMap::new(),
            max_outstanding_services: 32,
            max_accepted_passengers: 1000,
            expected_buses: Vec::new(),
            restore_label: false,
            label_drift_grace_seconds: 600,
            max_passengers_per_project: 500,
            max_memory_overcommit: 1.0,
            derive_reserve: DeriveReserve::Suggest,
            manager_takes_passengers: false,
            max_cpu_pressure: 80,
            max_io_pressure: 30,
            max_memory_pressure: 30,
            placement_io_weight: 1.0,
            placement_cpu_weight: 0.5,
            unreported_max_passengers: None,
            arch_share: BTreeMap::new(),
            io_attribution_percent: 15,
            io_attribution_minutes: 5,
            smartctl_image: None,
            overload_clear_seconds: None,
            pins: false,
            pin_after_seconds: None,
            pin_stop_margin_seconds: 180,
            pin_bus_gone_seconds: 120,
            pin_drain_after_seconds: 1800,
            pin_move_gain_seconds: 300,
            over_ask_warn_percent: crate::estimates::DEFAULT_WARN_PERCENT,
            estimate_boarding: true,
            estimate_overrun_share: 0.2,
            estimate_trust_window: 20,
            estimate_suspend_hours: 24,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// Anything but loopback needs `tls_cert` and `tls_key`.
    pub listen: String,
    pub state_dir: PathBuf,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    /// Client tokens and their principals; readable by the coordinator's account only.
    pub tokens_file: Option<PathBuf>,
    /// How bus containers reach the coordinator. With it the fleet's images run `depot-runner`,
    /// which reports back here; without it a passenger's argv is the container's command.
    pub bus_url: Option<String>,
    /// The CA (PEM) buses check the coordinator's certificate against, when it is not public.
    pub bus_ca: Option<PathBuf>,
    pub public_url: Option<String>,
    pub backup: Option<Backup>,
    pub report_wait_seconds: Option<u64>,
    pub spool_dir: Option<PathBuf>,
    pub journal_volume: Option<PathBuf>,
    pub blob_dir: Option<PathBuf>,
    pub reserve: Option<Reserve>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reserve {
    pub cpu: String,
    pub memory: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub to: PathBuf,
    #[serde(default = "backup_every")]
    pub every: String,
    #[serde(default = "backup_keep")]
    pub keep: usize,
    pub drill_image: Option<String>,
}

fn backup_every() -> String {
    "15m".into()
}

fn backup_keep() -> usize {
    96
}

impl Server {
    pub fn report_wait(&self) -> u64 {
        match self.bus_url {
            Some(_) => self.report_wait_seconds.unwrap_or(600),
            None => 0,
        }
    }
}
impl Server {
    pub fn blob_dir(&self) -> &std::path::Path {
        self.blob_dir.as_deref().unwrap_or(&self.state_dir)
    }
}

impl Default for Server {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8787".into(),
            state_dir: PathBuf::from("depot-state"),
            tls_cert: None,
            tls_key: None,
            tokens_file: None,
            bus_url: None,
            bus_ca: None,
            public_url: None,
            backup: None,
            report_wait_seconds: None,
            spool_dir: None,
            journal_volume: None,
            blob_dir: None,
            reserve: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Client {
    pub url: String,
    /// The bearer token's file. Tokens are never written in this config.
    pub token_file: Option<PathBuf>,
    pub ca_file: Option<PathBuf>,
    /// Directories a luggage may be taken from. Empty allows the current worktree only.
    pub workspace_roots: Vec<PathBuf>,
    /// Added to the built-in secret exclusions of luggage.
    pub exclude: Vec<String>,
    pub no_git: bool,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            url: "http://127.0.0.1:8787".into(),
            token_file: None,
            ca_file: None,
            workspace_roots: Vec::new(),
            exclude: Vec::new(),
            no_git: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cleanup {
    pub keep_last_images: u32,
    pub registry_keep_last: u32,
    pub state_dir_ceiling: String,
    pub docker_hosts: BTreeMap<String, String>,
    pub reap: ReapMode,
    pub reap_min_age_minutes: u64,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self {
            keep_last_images: 3,
            registry_keep_last: 3,
            state_dir_ceiling: "50GiB".into(),
            docker_hosts: BTreeMap::new(),
            reap: ReapMode::Report,
            reap_min_age_minutes: 30,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReapMode {
    Off,
    #[default]
    Report,
    On,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cache {
    pub affinity_wait_seconds: u64,
    pub idle_days: u32,
    pub max_bytes_per_bus: String,
    pub max_keys_per_principal: u32,
    pub forge: Option<Forge>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            affinity_wait_seconds: 120,
            idle_days: 7,
            max_bytes_per_bus: "50GiB".into(),
            max_keys_per_principal: 0,
            forge: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forge {
    pub api_url: String,
    pub token_file: PathBuf,
    #[serde(default = "forge_interval")]
    pub interval_seconds: u64,
}

fn forge_interval() -> u64 {
    120
}

fn loopback_or_socket(url: &str) -> bool {
    if url.starts_with("unix://") {
        return true;
    }
    let Some(rest) = url
        .strip_prefix("tcp://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Per passenger.
    #[serde(deserialize_with = "cpu_text")]
    pub max_cpu: String,
    pub max_memory: String,
    pub max_luggage: String,
    pub max_log_per_passenger: String,
    pub max_parcels_per_passenger: String,
    pub queue_timeout_seconds: u64,
    pub cancel_confirm_seconds: u64,
    pub start_timeout_seconds: u64,
    pub prepull_images: bool,
    pub max_execution_timeout_seconds: u64,
    pub max_memory_stall_minutes: u64,
    pub max_concurrent_staging: u32,
    pub retention_days: u32,
    /// How long one parcel upload from a runner may take, start to end.
    pub parcel_upload_timeout_seconds: u64,
    pub report_retry_seconds: u64,
    pub report_settle_seconds: u64,
    pub report_grace_seconds: u64,
    pub max_disk: Option<String>,
    pub disk_floor_percent: u8,
    pub disk_floor_bytes: Option<String>,
    pub max_auto_retries: u32,
    pub max_auto_retries_per_hour: u32,
    pub pass_budget_ms: u64,
    pub docker_call_timeout_ms: u64,
    pub manager_stale_seconds: u64,
}

impl Limits {
    pub fn floor_bytes(&self, total: u64) -> u64 {
        match &self.disk_floor_bytes {
            Some(set) => parse_bytes(set).unwrap_or(0),
            None => (20 << 30).min(total / 4),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_cpu: "16".into(),
            max_memory: "64GiB".into(),
            max_luggage: "1GiB".into(),
            max_log_per_passenger: "32MiB".into(),
            max_parcels_per_passenger: "1GiB".into(),
            queue_timeout_seconds: 14_400,
            cancel_confirm_seconds: 180,
            start_timeout_seconds: 600,
            prepull_images: true,
            max_execution_timeout_seconds: 86_400,
            max_memory_stall_minutes: 15,
            max_concurrent_staging: 4,
            retention_days: 7,
            parcel_upload_timeout_seconds: 900,
            report_retry_seconds: 1800,
            report_settle_seconds: 120,
            report_grace_seconds: 21_600,
            max_disk: None,
            disk_floor_percent: 10,
            disk_floor_bytes: None,
            max_auto_retries: 2,
            max_auto_retries_per_hour: 20,
            pass_budget_ms: 2_000,
            docker_call_timeout_ms: 5_000,
            manager_stale_seconds: 150,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(deserialize_with = "cpu_text")]
    pub cpu: String,
    pub memory: String,
    #[serde(default)]
    pub reserve_memory: Option<String>,
    pub execution_timeout_seconds: u64,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub disk: Option<String>,
    #[serde(default)]
    pub disk_use: DiskUse,
    #[serde(default)]
    pub caches: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub gpus: u32,
    #[serde(default)]
    pub retries: u32,
    #[serde(default)]
    pub cache_key: Option<String>,
    #[serde(default)]
    pub platform: Option<ProfilePlatform>,
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default)]
    pub estimate: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfilePlatform {
    Amd64,
    Arm64,
    Any,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub reference: String,
    #[serde(default)]
    pub platform: Platform,
    #[serde(default)]
    pub toolchains: Vec<String>,
}

pub fn unknown_image_alias(alias: &str, approved: &BTreeMap<String, Image>) -> DepotError {
    let known: Vec<&str> = approved.keys().map(String::as_str).collect();
    DepotError::new(
        ErrorCode::UnknownImageAlias,
        format!(
            "unknown image alias {alias:?}; this fleet approves: {}",
            if known.is_empty() {
                "none (add [images.<alias>])".to_string()
            } else {
                known.join(", ")
            }
        ),
    )
}

/// TOML may write a CPU count as `4`, `2.5` or `"2.5"`.
fn cpu_text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Cpu {
        Int(u64),
        Float(f64),
        Text(String),
    }
    Ok(match Cpu::deserialize(d)? {
        Cpu::Int(n) => n.to_string(),
        Cpu::Float(n) => n.to_string(),
        Cpu::Text(s) => s,
    })
}

pub const RETRY_BRAKE_REASON: &str = "held back by the fleet's limit of";

/// A passenger as a person or a driver describes it, before the profile is applied.
#[derive(Clone, Debug, Default)]
pub struct PassengerSpec {
    pub argv: Vec<String>,
    pub profile: Option<String>,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub disk: Option<String>,
    pub image: Option<String>,
    pub cwd: Option<String>,
    pub platform: Option<Platform>,
    pub execution_timeout_seconds: Option<u64>,
    pub queue_timeout_seconds: Option<u64>,
    pub env: BTreeMap<String, String>,
    pub parcels: Vec<ParcelPattern>,
    /// A fresh one is made when absent, so only a caller that repeats a key gets deduplication.
    pub idempotency_key: Option<String>,
    pub luggage: Option<String>,
    pub extra_luggage: BTreeMap<String, String>,
    pub project: Option<String>,
    pub driver: Option<String>,
    pub priority: Priority,
    pub requires: Vec<String>,
    pub gpus: u32,
    pub retries: Option<u32>,
    pub retry_on_timeout: bool,
    pub cache_key: Option<String>,
    pub pr: Option<u64>,
    pub repo: Option<String>,
    pub cache_reset: bool,
    pub branch: Option<String>,
    pub class: Option<String>,
    pub submitter: Option<String>,
    pub queue: Option<String>,
    pub group: Option<String>,
}

/// `90`, `45s`, `30m`, `2h` into seconds.
pub fn parse_duration_seconds(text: &str) -> Result<u64, DepotError> {
    let t = text.trim();
    let (number, unit) = match t.char_indices().last() {
        Some((i, 's')) => (&t[..i], 1),
        Some((i, 'm')) => (&t[..i], 60),
        Some((i, 'h')) => (&t[..i], 3600),
        _ => (t, 1),
    };
    number
        .parse::<u64>()
        .ok()
        .filter(|_| number.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| {
            DepotError::new(
                ErrorCode::InvalidArgument,
                format!("duration {text:?} is not like 90, 45s, 30m or 2h"),
            )
        })
}

/// The config file to read: the flag, else `DEPOT_CONFIG`, else `<config home>/depot/config.toml`
/// if it exists. A path named by the flag or the variable must exist; `load` reports it if not.
pub fn config_path(
    flag: Option<&Path>,
    env: Option<&Path>,
    config_home: Option<&Path>,
) -> Option<PathBuf> {
    flag.or(env.filter(|p| !p.as_os_str().is_empty()))
        .map(Path::to_path_buf)
        .or_else(|| {
            config_home
                .map(|h| h.join("depot").join("config.toml"))
                .filter(|p| p.is_file())
        })
}

/// [`config_path`] with this process's environment.
pub fn discover(flag: Option<&Path>) -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let home = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")));
    config_path(flag, var(CONFIG_ENV).as_deref(), home.as_deref())
}

const STARTER_PROFILES: [(&str, &str, &str, u64); 6] = [
    ("lint", "1", "2GiB", 10),
    ("unit-test", "2", "4GiB", 30),
    ("build", "4", "8GiB", 45),
    ("integration", "4", "8GiB", 45),
    ("e2e", "4", "8GiB", 60),
    ("release-build", "8", "16GiB", 90),
];

fn check_reserve(memory: u64, reserve: u64, overcommit: f64) -> Result<(), DepotError> {
    if reserve > memory {
        return Err(DepotError::new(
            ErrorCode::InvalidResourceRequest,
            format!("reserve_memory {reserve} is above the memory limit {memory}"),
        ));
    }
    if (reserve as f64) * overcommit < memory as f64 {
        return Err(DepotError::new(
            ErrorCode::InvalidResourceRequest,
            format!(
                "reserve_memory {reserve} against a limit of {memory} is deeper than fleet.max_memory_overcommit {overcommit} allows"
            ),
        ));
    }
    Ok(())
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

impl DepotConfig {
    pub fn pin_after_seconds(&self) -> u64 {
        self.fleet
            .pin_after_seconds
            .unwrap_or_else(|| 3600.min(self.limits.queue_timeout_seconds / 2))
    }

    pub fn overload_clear_seconds(&self) -> u64 {
        self.fleet
            .overload_clear_seconds
            .unwrap_or_else(|| 3600.min(self.limits.queue_timeout_seconds / 2))
    }

    /// Parses and validates. Unknown keys are errors, so a typo cannot silently lift a limit.
    pub fn parse(text: &str) -> Result<Self, DepotError> {
        let config: Self = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn with_client_setting(text: &str, key: &str, value: &str) -> Result<String, DepotError> {
        let field = key
            .strip_prefix("client.")
            .filter(|field| ["url", "token_file", "ca_file"].contains(field))
            .ok_or_else(|| {
                invalid(format!(
                    "{key:?} is not a setting this command writes; use client.url, client.token_file or client.ca_file"
                ))
            })?;
        let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
        if field == "url"
            && !value.starts_with("https://")
            && !loopback.iter().any(|l| value.starts_with(l))
        {
            return Err(invalid(format!(
                "client.url {value:?} must be https, so your token is not sent in the clear"
            )));
        }
        let mut table: toml::Table = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        table
            .entry("client")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or_else(|| invalid("client is not a table".into()))?
            .insert(field.into(), toml::Value::String(value.into()));
        let written = toml::to_string(&table).map_err(|e| invalid(e.to_string()))?;
        Self::parse(&written)?;
        Ok(written)
    }

    /// Reads the file, or the defaults when there is none.
    pub fn load(path: Option<&Path>) -> Result<Self, DepotError> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = std::fs::read_to_string(path)
            .map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?;
        let mut config = Self::parse(&text)
            .map_err(|e| invalid(format!("{}: {}", path.display(), e.message)))?;
        config.source = Some(path.to_path_buf());
        Ok(config)
    }

    pub fn select(&self, name: &str) -> Result<Self, DepotError> {
        let chosen = self.coordinators.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.coordinators.keys().map(String::as_str).collect();
            let known = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            invalid(format!(
                "no coordinator {name:?} in {}; its [coordinators.<name>] tables: {known}",
                self.where_from()
            ))
        })?;
        Ok(Self {
            client: chosen.clone(),
            chosen: Some(name.to_string()),
            ..self.clone()
        })
    }

    pub fn where_from(&self) -> String {
        match &self.source {
            Some(path) => path.display().to_string(),
            None => "no depot config file (looked for $DEPOT_CONFIG, then <config home>/depot/config.toml, so the defaults apply)".to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), DepotError> {
        let fleet = &self.fleet.name;
        if !is_name(fleet) || fleet.len() > MAX_FLEET_NAME || fleet.contains(['.', '_']) {
            return Err(invalid(format!(
                "fleet.name {fleet:?} must be 1 to {MAX_FLEET_NAME} lower case letters, digits or `-` (it goes into service names)"
            )));
        }
        if let Some((what, driver)) = self
            .fleet
            .driver
            .iter()
            .map(|driver| ("fleet".to_string(), driver))
            .chain(self.buses.iter().filter_map(|(name, bus)| {
                bus.driver
                    .as_ref()
                    .map(|driver| (format!("buses.{name}"), driver))
            }))
            .find(|(_, driver)| !is_name(driver))
        {
            return Err(invalid(format!(
                "{what}.driver {driver:?} must be lower case letters, digits, `.`, `_` or `-`"
            )));
        }
        if !self
            .fleet
            .node_label
            .split_once('=')
            .is_some_and(|(k, v)| !k.is_empty() && !v.is_empty())
        {
            return Err(invalid(format!(
                "fleet.node_label {:?} must be `key=value`",
                self.fleet.node_label
            )));
        }
        if let Some(backup) = &self.server.backup {
            if parse_duration_seconds(&backup.every).is_err() {
                return Err(invalid(format!(
                    "server.backup.every {:?} must be a duration such as 15m",
                    backup.every
                )));
            }
            if backup.keep == 0 {
                return Err(invalid("server.backup.keep must be at least 1".into()));
            }
        }
        if self.fleet.max_outstanding_services == 0
            || self.fleet.max_accepted_passengers == 0
            || self.fleet.max_passengers_per_project == 0
        {
            return Err(invalid(
                "fleet.max_outstanding_services, max_accepted_passengers and max_passengers_per_project must be at least 1"
                    .into(),
            ));
        }
        for (name, bus) in &self.buses {
            if bus.disk_slots == Some(DiskSlots::Count(0)) {
                return Err(invalid(format!(
                    "buses.{name}.disk_slots must be at least 1"
                )));
            }
            if let Some(group) = &bus.disk_group {
                if bus.disk_slots.is_some() {
                    return Err(invalid(format!(
                        "buses.{name} has both disk_group and disk_slots; the group's disk_slots is the budget, so drop the bus's"
                    )));
                }
                if !self.disk_groups.contains_key(group) {
                    return Err(invalid(format!(
                        "buses.{name}.disk_group {group:?} has no [disk_groups.{group}] entry"
                    )));
                }
            }
        }
        for (name, group) in &self.disk_groups {
            if group.disk_slots == 0 {
                return Err(invalid(format!(
                    "disk_groups.{name}.disk_slots must be at least 1"
                )));
            }
        }
        for (bus, url) in &self.cleanup.docker_hosts {
            if !loopback_or_socket(url) {
                return Err(invalid(format!(
                    "cleanup.docker_hosts.{bus} {url:?} must be a unix:// socket or a loopback tcp:// address: the Docker API takes no password, so forward a remote bus's socket (for example over ssh) instead of exposing it"
                )));
            }
        }
        parse_bytes(&self.cleanup.state_dir_ceiling)
            .map_err(|e| invalid(format!("cleanup.state_dir_ceiling: {}", e.message)))?;
        let mut listed = std::collections::BTreeSet::new();
        for name in &self.fleet.expected_buses {
            let plain = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            if !plain || !listed.insert(name.to_ascii_lowercase()) {
                return Err(invalid(format!(
                    "fleet.expected_buses entry {name:?} must be a host name (letters, digits, `.`, `_`, `-`) listed once"
                )));
            }
        }
        if self.fleet.manager_takes_passengers && self.server.reserve.is_none() {
            return Err(invalid(
                "fleet.manager_takes_passengers = true makes the coordinator's bus a bus, which needs server.reserve to hold the control plane's share back: set server.reserve, or remove fleet.manager_takes_passengers"
                    .into(),
            ));
        }
        for name in &self.fleet.expected_buses {
            let control = self
                .buses
                .iter()
                .any(|(bus, n)| bus.eq_ignore_ascii_case(name) && n.role == Some(Role::Control));
            if control {
                return Err(invalid(format!(
                    "fleet.expected_buses lists {name:?}, but buses.{name}.role is \"control\": a control bus never takes passengers"
                )));
            }
        }
        let listen: SocketAddr = self.server.listen.parse().map_err(|_| {
            invalid(format!(
                "server.listen {:?} must be `IP:PORT`",
                self.server.listen
            ))
        })?;
        if self.server.tls_cert.is_some() != self.server.tls_key.is_some() {
            return Err(invalid(
                "server.tls_cert and server.tls_key go together".into(),
            ));
        }
        if !listen.ip().is_loopback() && self.server.tls_cert.is_none() {
            return Err(invalid(format!(
                "server.listen {listen} is not loopback, so server.tls_cert and server.tls_key are required"
            )));
        }
        if let Some(url) = &self.server.bus_url {
            let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
            if !url.starts_with("https://") && !loopback.iter().any(|l| url.starts_with(l)) {
                return Err(invalid(format!(
                    "server.bus_url {url:?} must be https, so a passenger's token is not sent in the clear"
                )));
            }
        }
        if let Some(url) = &self.server.public_url {
            let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
            if !url.starts_with("https://") && !loopback.iter().any(|l| url.starts_with(l)) {
                return Err(invalid(format!(
                    "server.public_url {url:?} must be https, so a client does not move its token to a plain address"
                )));
            }
        }
        self.server_reserve()?;
        let overcommit = self.fleet.max_memory_overcommit;
        if !overcommit.is_finite() || overcommit < 1.0 {
            return Err(invalid(
                "fleet.max_memory_overcommit must be a number of at least 1".into(),
            ));
        }
        let shares = self.fleet.arch_share.values();
        if shares.clone().any(|s| !(0.0..=1.0).contains(s)) || shares.sum::<f64>() > 1.0 {
            return Err(invalid(
                "fleet.arch_share takes a share from 0 to 1 per arch, adding up to at most 1"
                    .into(),
            ));
        }
        if self.fleet.unreported_max_passengers == Some(0) {
            return Err(invalid(
                "fleet.unreported_max_passengers must be at least 1; leave it out to not cap a bus that sends no load report".into(),
            ));
        }
        if !(1..=100).contains(&self.fleet.io_attribution_percent)
            || self.fleet.io_attribution_minutes == 0
        {
            return Err(invalid(
                "fleet.io_attribution_percent must be 1 to 100 and fleet.io_attribution_minutes at least 1".into(),
            ));
        }
        let cap = self.cap()?;
        for (name, bus) in &self.buses {
            if let Some(disk) = &bus.disk {
                parse_bytes(disk).map_err(|e| invalid(format!("buses.{name}.disk: {e}")))?;
            }
        }
        if let Some(max) = &self.limits.max_disk {
            parse_bytes(max).map_err(|e| invalid(format!("limits.max_disk: {e}")))?;
        }
        if let Some(floor) = &self.limits.disk_floor_bytes {
            parse_bytes(floor).map_err(|e| invalid(format!("limits.disk_floor_bytes: {e}")))?;
        }
        if self.limits.disk_floor_percent > 100 {
            return Err(invalid(
                "limits.disk_floor_percent is a percentage from 0 to 100".into(),
            ));
        }
        for (key, value) in [
            ("max_luggage", &self.limits.max_luggage),
            ("max_log_per_passenger", &self.limits.max_log_per_passenger),
            (
                "max_parcels_per_passenger",
                &self.limits.max_parcels_per_passenger,
            ),
        ] {
            parse_bytes(value).map_err(|e| invalid(format!("limits.{key}: {e}")))?;
        }
        parse_bytes(&self.cache.max_bytes_per_bus)
            .map_err(|e| invalid(format!("cache.max_bytes_per_bus: {e}")))?;
        if self.limits.pass_budget_ms == 0 {
            return Err(invalid("limits.pass_budget_ms must be at least 1".into()));
        }
        if self.limits.docker_call_timeout_ms == 0 {
            return Err(invalid(
                "limits.docker_call_timeout_ms must be at least 1".into(),
            ));
        }
        if self.limits.manager_stale_seconds == 0 {
            return Err(invalid(
                "limits.manager_stale_seconds must be at least 1".into(),
            ));
        }
        if self.limits.queue_timeout_seconds == 0
            || self.limits.cancel_confirm_seconds == 0
            || self.limits.start_timeout_seconds == 0
            || self.limits.max_execution_timeout_seconds == 0
            || self.limits.max_concurrent_staging == 0
            || self.limits.parcel_upload_timeout_seconds == 0
            || self.limits.report_settle_seconds == 0
        {
            return Err(invalid(
                "limits: timeouts and max_concurrent_staging must be at least 1".into(),
            ));
        }
        if self.limits.max_auto_retries > 5 {
            return Err(invalid("limits.max_auto_retries cannot be above 5".into()));
        }
        if self.limits.report_retry_seconds == 0
            || self.limits.report_grace_seconds < self.limits.report_retry_seconds
        {
            return Err(invalid(
                "limits.report_retry_seconds must be at least 1 and no more than limits.report_grace_seconds"
                    .into(),
            ));
        }
        if let Some(seconds) = self.fleet.overload_clear_seconds {
            if seconds == 0 || seconds >= self.limits.queue_timeout_seconds {
                return Err(invalid(format!(
                    "fleet.overload_clear_seconds must be above 0 and below limits.queue_timeout_seconds ({}), got {seconds}",
                    self.limits.queue_timeout_seconds
                )));
            }
        }
        if let Some(seconds) = self.fleet.pin_after_seconds {
            if seconds >= self.limits.queue_timeout_seconds {
                return Err(invalid(format!(
                    "fleet.pin_after_seconds must be below limits.queue_timeout_seconds ({}), got {seconds}",
                    self.limits.queue_timeout_seconds
                )));
            }
        }
        if self.fleet.pins && self.fleet.pin_stop_margin_seconds < self.limits.report_settle_seconds
        {
            return Err(invalid(format!(
                "fleet.pin_stop_margin_seconds must be at least limits.report_settle_seconds ({}), got {}",
                self.limits.report_settle_seconds, self.fleet.pin_stop_margin_seconds
            )));
        }
        if let Some(reference) = &self.fleet.smartctl_image {
            let pinned = reference
                .split_once("@sha256:")
                .is_some_and(|(repo, digest)| {
                    !repo.is_empty() && crate::luggage::is_digest(digest)
                });
            if !pinned {
                return Err(invalid(format!(
                    "fleet.smartctl_image must be pinned as `repository@sha256:<64 hex digits>`, because the container gets raw disk access and a tag can move; got {reference:?}"
                )));
            }
        }
        for (name, image) in &self.images {
            let pinned = image
                .reference
                .split_once("@sha256:")
                .is_some_and(|(repo, digest)| {
                    !repo.is_empty() && crate::luggage::is_digest(digest)
                });
            if !is_name(name) || !pinned {
                return Err(invalid(format!(
                    "images.{name}: the alias must be lower case and the reference `repository@sha256:<64 hex digits>`, got {:?}",
                    image.reference
                )));
            }
        }
        let declared: BTreeSet<&str> = self
            .buses
            .values()
            .flat_map(|n| n.labels.iter().map(String::as_str))
            .collect();
        for (name, bus) in &self.buses {
            if let Some(label) = bus.labels.iter().find(|l| !is_name(l)) {
                return Err(invalid(format!(
                    "buses.{name}: label {label:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`)"
                )));
            }
            if let Some(label) = bus.exclusive.iter().find(|l| !bus.labels.contains(l)) {
                return Err(invalid(format!(
                    "buses.{name}: exclusive label {label:?} is not one of its labels"
                )));
            }
        }
        let drivers: BTreeSet<&str> = self
            .buses
            .values()
            .filter_map(|bus| bus.driver.as_deref())
            .chain([self.fleet_driver()])
            .collect();
        for (name, profile) in &self.profiles {
            if let Some(label) = profile.requires.iter().find(|l| {
                !is_label(l)
                    || !(declared.contains(l.as_str())
                        || l.starts_with(CPU_LABEL)
                        || l.starts_with(BUS_LABEL)
                        || l.strip_prefix(DRIVER_LABEL)
                            .is_some_and(|driver| drivers.contains(driver)))
            }) {
                return Err(invalid(format!(
                    "profiles.{name}: requires {label:?}, which no [buses.*] declares"
                )));
            }
            let at = |e: DepotError| invalid(format!("profiles.{name}: {e}"));
            let r = ResourceRequest::parse(&profile.cpu, &profile.memory).map_err(at)?;
            r.check_cap(&cap).map_err(at)?;
            if let Some(disk) = &profile.disk {
                parse_bytes(disk).map_err(at)?;
            }
            if let Some(unknown) = profile
                .caches
                .iter()
                .find(|c| !crate::cache::KNOWN.contains(&c.as_str()))
            {
                return Err(invalid(format!(
                    "profiles.{name}: unknown cache {unknown:?}; one of: {}",
                    crate::cache::KNOWN.join(", ")
                )));
            }
            if let Some(reserve) = &profile.reserve_memory {
                let reserve = parse_bytes(reserve).map_err(at)?;
                check_reserve(r.memory_bytes, reserve, overcommit).map_err(at)?;
            }
            if profile.estimate.as_deref().is_some_and(|e| e != "history") {
                return Err(invalid(format!(
                    "profiles.{name}: estimate can only be \"history\", got {:?}",
                    profile.estimate.as_deref().unwrap_or_default()
                )));
            }
            if profile.cache_key.as_deref().is_some_and(|k| k != "branch") {
                return Err(invalid(format!(
                    "profiles.{name}: cache_key can only be \"branch\", got {:?}",
                    profile.cache_key.as_deref().unwrap_or_default()
                )));
            }
            if !is_name(name) || profile.execution_timeout_seconds == 0 {
                return Err(invalid(format!(
                    "profiles.{name}: needs a lower case name and a positive timeout"
                )));
            }
        }
        let queues = self.queues();
        let mut claimed: BTreeMap<BTreeSet<&str>, &str> = BTreeMap::new();
        for (name, queue) in &self.queues {
            let at = |key: &str, what: String| invalid(format!("queues.{name}.{key} {what}"));
            if !is_name(name) {
                return Err(invalid(format!(
                    "queues.{name}: the name must be lower case letters, digits, `.`, `_` or `-`"
                )));
            }
            if queue.priority > 100 {
                return Err(at("priority", "must be 0 to 100".into()));
            }
            if let Some(label) = queue.labels.iter().find(|l| !is_name(l)) {
                return Err(at("labels", format!("{label:?} is not a plain name")));
            }
            let unknown = queue.buses.iter().find(|b| {
                !(self.buses.keys().chain(&self.fleet.expected_buses))
                    .any(|k| k.eq_ignore_ascii_case(b))
            });
            if let Some(bus) = unknown {
                return Err(at(
                    "buses",
                    format!(
                        "names {bus:?}, which is in neither [buses.*] nor fleet.expected_buses"
                    ),
                ));
            }
            if queues[name].buses.is_empty() && name != "default" {
                return Err(at(
                    "buses",
                    "names no bus: list buses, or labels that a bus carries".into(),
                ));
            }
            if let Some(target) = queue
                .lend_to
                .iter()
                .find(|t| *t == name || !queues.contains_key(*t))
            {
                return Err(at(
                    "lend_to",
                    format!("names {target:?}, which is this queue or not a queue"),
                ));
            }
            if let Some(label) = queue.requires.iter().find(|label| {
                queues[name].buses.iter().any(|bus| {
                    !self
                        .buses
                        .iter()
                        .any(|(key, b)| key.eq_ignore_ascii_case(bus) && b.labels.contains(label))
                })
            }) {
                return Err(at(
                    "requires",
                    format!("lists {label:?}, which not every bus of the queue carries"),
                ));
            }
            if !queue.requires.is_empty() {
                let set: BTreeSet<&str> = queue.requires.iter().map(String::as_str).collect();
                if let Some(other) = claimed.insert(set, name) {
                    return Err(at(
                        "requires",
                        format!("is the same set as queues.{other}.requires"),
                    ));
                }
            }
            if let Some(cpu) = &queue.max_cpu {
                if parse_cpu(cpu).map_err(|e| at("max_cpu", e.message))? > cap.nano_cpus {
                    return Err(at("max_cpu", format!("{cpu:?} is above limits.max_cpu")));
                }
            }
            if let Some(memory) = &queue.max_memory {
                if parse_bytes(memory).map_err(|e| at("max_memory", e.message))? > cap.memory_bytes
                {
                    return Err(at(
                        "max_memory",
                        format!("{memory:?} is above limits.max_memory"),
                    ));
                }
            }
        }
        if !self.queues.is_empty() && queues.get("default").is_none_or(|q| q.buses.is_empty()) {
            return Err(invalid(
                "queues.default.buses names no bus: every bus is in another queue, so leave one out of them or list it under [queues.default]"
                    .into(),
            ));
        }
        for (name, profile) in &self.profiles {
            if let Some(queue) = profile.queue.as_ref().filter(|q| !queues.contains_key(*q)) {
                return Err(invalid(format!(
                    "profiles.{name}.queue names {queue:?}, which is not a queue"
                )));
            }
        }
        Ok(())
    }

    pub fn server_reserve(&self) -> Result<Option<ResourceRequest>, DepotError> {
        self.server
            .reserve
            .as_ref()
            .map(|r| {
                ResourceRequest::parse(&r.cpu, &r.memory)
                    .map_err(|e| invalid(format!("server.reserve: {e}")))
            })
            .transpose()
    }

    /// The per-passenger resource ceiling.
    pub fn cap(&self) -> Result<ResourceRequest, DepotError> {
        Ok(ResourceRequest {
            nano_cpus: parse_cpu(&self.limits.max_cpu)
                .map_err(|e| invalid(format!("limits.max_cpu: {e}")))?,
            memory_bytes: parse_bytes(&self.limits.max_memory)
                .map_err(|e| invalid(format!("limits.max_memory: {e}")))?,
        })
    }

    /// A profile of this config, else the built-in one.
    pub fn profile(&self, name: &str) -> Result<Profile, DepotError> {
        if let Some(p) = self.profiles.get(name) {
            return Ok(p.clone());
        }
        STARTER_PROFILES
            .iter()
            .find(|p| p.0 == name)
            .map(|&(_, cpu, memory, minutes)| Profile {
                cpu: cpu.into(),
                memory: memory.into(),
                reserve_memory: None,
                execution_timeout_seconds: minutes * 60,
                image: None,
                disk: None,
                disk_use: DiskUse::Heavy,
                queue: None,
                caches: Vec::new(),
                requires: Vec::new(),
                gpus: 0,
                retries: 0,
                cache_key: None,
                platform: None,
                estimate: None,
            })
            .ok_or_else(|| {
                let mut names: Vec<&str> = STARTER_PROFILES.iter().map(|p| p.0).collect();
                names.extend(self.profiles.keys().map(String::as_str));
                names.sort_unstable();
                names.dedup();
                DepotError::new(
                    ErrorCode::UnknownProfile,
                    format!("unknown profile {name:?}; one of: {}", names.join(", ")),
                )
            })
    }

    pub fn queues(&self) -> BTreeMap<String, Queue> {
        let mut known: Vec<&str> = Vec::new();
        for name in self.buses.keys().chain(&self.fleet.expected_buses) {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(name)) {
                known.push(name);
            }
        }
        known.sort_unstable();
        let canonical = |name: &str| {
            known
                .iter()
                .find(|k| k.eq_ignore_ascii_case(name))
                .map_or_else(|| name.to_string(), |k| k.to_string())
        };
        let exclusive_of = |name: &str| {
            self.buses
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map_or(&[][..], |(_, bus)| bus.exclusive.as_slice())
        };
        let mut queues = BTreeMap::new();
        if self.queues.is_empty() {
            let labels: BTreeSet<&String> =
                self.buses.values().flat_map(|b| &b.exclusive).collect();
            for label in labels {
                queues.insert(
                    label.clone(),
                    Queue {
                        buses: known
                            .iter()
                            .filter(|k| exclusive_of(k).contains(label))
                            .map(|k| k.to_string())
                            .collect(),
                        requires: vec![label.clone()],
                        ..Queue::default()
                    },
                );
            }
            queues.insert(
                "default".to_string(),
                Queue {
                    buses: known
                        .iter()
                        .filter(|k| exclusive_of(k).is_empty())
                        .map(|k| k.to_string())
                        .collect(),
                    ..Queue::default()
                },
            );
            return queues;
        }
        for (name, queue) in &self.queues {
            let mut buses: BTreeSet<String> = queue.buses.iter().map(|b| canonical(b)).collect();
            if !queue.labels.is_empty() {
                buses.extend(
                    self.buses
                        .iter()
                        .filter(|(_, bus)| queue.labels.iter().all(|l| bus.labels.contains(l)))
                        .map(|(key, _)| key.clone()),
                );
            }
            queues.insert(
                name.clone(),
                Queue {
                    buses: buses.into_iter().collect(),
                    ..queue.clone()
                },
            );
        }
        let named: BTreeSet<String> = queues.values().flat_map(|q| q.buses.clone()).collect();
        let unnamed: Vec<String> = known
            .iter()
            .filter(|k| !named.contains(**k))
            .map(|k| k.to_string())
            .collect();
        if !unnamed.is_empty() || queues.contains_key("default") {
            let default = queues.entry("default".to_string()).or_default();
            default.buses.extend(unnamed);
            default.buses.sort();
        }
        queues
    }

    pub fn refuse_queue_removal(
        &self,
        next: &DepotConfig,
        unfinished: &BTreeMap<String, u64>,
    ) -> Result<(), DepotError> {
        let kept = next.queues();
        match self
            .queues()
            .keys()
            .filter(|name| !kept.contains_key(*name))
            .find_map(|name| unfinished.get(name).filter(|n| **n > 0).map(|n| (name, n)))
        {
            Some((name, count)) => Err(invalid(format!(
                "queues.{name} cannot be removed while {count} passenger{} in it {} unfinished",
                if *count == 1 { "" } else { "s" },
                if *count == 1 { "is" } else { "are" },
            ))),
            None => Ok(()),
        }
    }

    pub fn reloaded(&self, mut next: DepotConfig) -> Reloaded {
        let wanted = serde_json::to_value(&next).unwrap_or_default();
        next.server = self.server.clone();
        next.client = self.client.clone();
        next.coordinators = self.coordinators.clone();
        next.fleet.name = self.fleet.name.clone();
        next.fleet.driver = self.fleet.driver.clone();
        next.fleet.node_label = self.fleet.node_label.clone();
        next.fleet.bus_engines = self.fleet.bus_engines.clone();
        next.fleet.manager_takes_passengers = self.fleet.manager_takes_passengers;
        for (name, bus) in &mut next.buses {
            bus.role = self.buses.get(name).and_then(|n| n.role);
        }
        for (name, bus) in &self.buses {
            if bus.role.is_some() && !next.buses.contains_key(name) {
                next.buses.insert(
                    name.clone(),
                    Bus {
                        role: bus.role,
                        ..Bus::default()
                    },
                );
            }
        }
        let old = serde_json::to_value(self).unwrap_or_default();
        let kept = serde_json::to_value(&next).unwrap_or_default();
        let mut changed = Vec::new();
        differing(String::new(), &old, &kept, &mut changed);
        let mut asked = Vec::new();
        differing(String::new(), &old, &wanted, &mut asked);
        let pinned = |key: &String| {
            key.starts_with("server.")
                || matches!(
                    key.as_str(),
                    "fleet.name"
                        | "fleet.driver"
                        | "fleet.node_label"
                        | "fleet.bus_engines"
                        | "fleet.manager_takes_passengers"
                        | "limits.docker_call_timeout_ms"
                        | "limits.manager_stale_seconds"
                )
                || (key.starts_with("buses.") && key.ends_with(".role"))
        };
        Reloaded {
            config: next,
            changed,
            restart_needed: asked.into_iter().filter(pinned).collect(),
        }
    }

    pub fn set_bus_role(&mut self, name: &str, role: Role) {
        let key = self
            .buses
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()
            .unwrap_or_else(|| name.to_owned());
        self.buses.entry(key).or_default().role = Some(role);
    }

    pub fn bus_roles(&self) -> impl Iterator<Item = (String, Role)> + '_ {
        self.buses
            .iter()
            .filter_map(|(name, bus)| Some((name.clone(), bus.role?)))
    }

    pub fn fleet_driver(&self) -> &str {
        self.fleet.driver.as_deref().unwrap_or("swarm")
    }

    pub fn is_control(&self, bus: &BusInfo) -> bool {
        let role = self
            .bus_roles()
            .find(|(name, _)| name.eq_ignore_ascii_case(&bus.hostname))
            .map(|(_, role)| role);
        match role {
            Some(role) => role == Role::Control,
            None => bus.hosts_coordinator && !self.fleet.manager_takes_passengers,
        }
    }

    pub fn coordinator_eligible_failure(&self, buses: &[BusInfo]) -> Option<String> {
        buses.iter().find(|n| n.eligible && n.hosts_coordinator && self.is_control(n)).map(|n| {
            format!(
                "{} runs the coordinator and takes passengers: set fleet.manager_takes_passengers = false (the default), or give it buses.{}.role = \"bus\" together with server.reserve",
                n.hostname, n.hostname
            )
        })
    }

    pub fn profile_shape_warnings(&self, buses: &[BusInfo]) -> Vec<String> {
        const GIB: f64 = (1u64 << 30) as f64;
        const SLACK: f64 = 1.5;
        let per_cpu = |r: &ResourceRequest| {
            r.memory_bytes as f64 / GIB / (r.nano_cpus as f64 / NANOS_PER_CPU as f64)
        };
        let shapes: Vec<f64> = buses
            .iter()
            .filter(|n| n.eligible && n.total.nano_cpus > 0)
            .map(|n| per_cpu(&n.total))
            .collect();
        if shapes.is_empty() {
            return Vec::new();
        }
        let roomiest = shapes.iter().copied().fold(0.0, f64::max);
        let mut names: Vec<&str> = STARTER_PROFILES.iter().map(|p| p.0).collect();
        names.extend(self.profiles.keys().map(String::as_str));
        names.sort_unstable();
        names.dedup();
        names
            .into_iter()
            .filter_map(|name| {
                let profile = self.profile(name).ok()?;
                let mut asks = ResourceRequest::parse(&profile.cpu, &profile.memory).ok()?;
                if let Some(reserve) = profile.reserve_memory.as_deref().and_then(|r| parse_bytes(r).ok()) {
                    asks.memory_bytes = reserve;
                }
                let ratio = per_cpu(&asks);
                (ratio > roomiest * SLACK).then(|| {
                    format!(
                        "profile {name:?} reserves {ratio:.1} GiB per CPU and no eligible bus offers more than {roomiest:.1} GiB per CPU, so its CPUs will sit idle"
                    )
                })
            })
            .collect()
    }

    /// What a client sends: the profile with the flags laid over it, then checked.
    pub fn request(&self, spec: PassengerSpec) -> Result<PassengerRequest, DepotError> {
        self.request_noted(spec).map(|(request, _)| request)
    }

    pub fn request_noted(
        &self,
        spec: PassengerSpec,
    ) -> Result<(PassengerRequest, Option<String>), DepotError> {
        self.resolve(spec, false)
    }

    fn resolve(
        &self,
        spec: PassengerSpec,
        any: bool,
    ) -> Result<(PassengerRequest, Option<String>), DepotError> {
        let profile = spec
            .profile
            .as_deref()
            .map(|n| self.profile(n))
            .transpose()?;
        let pick = |flag: Option<String>, from: Option<&String>, what: &str| {
            flag.or_else(|| from.cloned()).ok_or_else(|| {
                DepotError::new(
                    ErrorCode::InvalidResourceRequest,
                    format!(
                        "no {what}: give --{what}, or a --profile; passengers never run without a limit"
                    ),
                )
            })
        };
        let cpu = pick(spec.cpu, profile.as_ref().map(|p| &p.cpu), "cpu")?;
        let memory = pick(spec.memory, profile.as_ref().map(|p| &p.memory), "memory")?;
        let disk_bytes = spec
            .disk
            .or_else(|| profile.as_ref().and_then(|p| p.disk.clone()))
            .map(|d| parse_bytes(&d))
            .transpose()?;
        let image = spec
            .image
            .or_else(|| profile.as_ref().and_then(|p| p.image.clone()))
            .unwrap_or_else(|| DEFAULT_IMAGE.into());
        let flagged = spec.platform.is_some();
        let from_profile = profile.as_ref().and_then(|p| p.platform);
        let own_platform = self.images.get(&image).map(|i| i.platform);
        let platform = if any {
            own_platform.unwrap_or_default()
        } else {
            spec.platform
                .or(match from_profile {
                    Some(ProfilePlatform::Amd64) => Some(Platform { arch: Arch::Amd64 }),
                    Some(ProfilePlatform::Arm64) => Some(Platform { arch: Arch::Arm64 }),
                    _ => None,
                })
                .or(own_platform)
                .unwrap_or_default()
        };
        let named = !any
            && (flagged
                || matches!(
                    from_profile,
                    Some(ProfilePlatform::Amd64 | ProfilePlatform::Arm64)
                ));
        let image = if named {
            self.alias_for(&image, platform.arch).unwrap_or(image)
        } else {
            image
        };
        let request = PassengerRequest {
            argv: spec.argv,
            cwd: spec.cwd.unwrap_or_else(|| ".".into()),
            image,
            resources: ResourceRequest::parse(&cpu, &memory)?,
            platform,
            queue_timeout_seconds: spec.queue_timeout_seconds,
            execution_timeout_seconds: spec
                .execution_timeout_seconds
                .or_else(|| profile.as_ref().map(|p| p.execution_timeout_seconds))
                .unwrap_or(DEFAULT_EXECUTION_TIMEOUT_SECONDS),
            pids_limit: DEFAULT_PIDS_LIMIT,
            env: spec.env,
            parcels: spec.parcels,
            idempotency_key: spec
                .idempotency_key
                .unwrap_or_else(|| TicketId::new().to_string()),
            luggage: spec.luggage,
            extra_luggage: spec.extra_luggage,
            profile: spec.profile,
            project: spec.project,
            driver: spec.driver,
            priority: spec.priority,
            disk_bytes,
            requires: spec
                .requires
                .into_iter()
                .chain(profile.iter().flat_map(|p| p.requires.clone()))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            gpus: spec.gpus.max(profile.as_ref().map_or(0, |p| p.gpus)),
            retries: spec
                .retries
                .unwrap_or_else(|| profile.as_ref().map_or(0, |p| p.retries)),
            retry_on_timeout: spec.retry_on_timeout,
            cache_key: spec
                .cache_key
                .or_else(|| {
                    spec.pr
                        .zip(spec.repo.as_deref())
                        .map(|(n, repo)| crate::request::pr_key(repo, n))
                })
                .or_else(|| {
                    profile
                        .as_ref()
                        .is_some_and(|p| p.cache_key.as_deref() == Some("branch"))
                        .then(|| spec.branch.clone())
                        .flatten()
                }),
            pr: spec.pr,
            repo: spec.repo,
            cache_reset: spec.cache_reset,
            estimate_seconds: None,
            alternatives: Vec::new(),
            class: spec.class,
            submitter: spec.submitter,
            queue: spec.queue,
            group: spec.group,
            reserve_memory_bytes: profile
                .as_ref()
                .and_then(|p| p.reserve_memory.as_deref())
                .map(parse_bytes)
                .transpose()?,
        };
        request.check()?;
        if any {
            return Ok((self.with_alternatives(request)?, None));
        }
        let pinned = named || request.gpus > 0;
        if pinned {
            return Ok((request, None));
        }
        let request = self.with_alternatives(request)?;
        let named_by_arch = request
            .image
            .split('-')
            .any(|part| part == "amd64" || part == "arm64");
        let listed = self.images.contains_key(&request.image);
        let note = (request.alternatives.is_empty() && listed && !named_by_arch).then(|| {
            format!(
                "image {} has no partner for the other CPU type, so this runs on {} buses only; add an approved alias for the other arch to let it run on either",
                request.image,
                request.platform.arch.as_str()
            )
        });
        Ok((request, note))
    }

    pub async fn with_fleet_images(&self, client: &dyn DepotClient) -> Self {
        let mut config = self.clone();
        if let Ok(fleet) = client.images().await {
            config.images = fleet.images;
        }
        config
    }

    pub fn any_arch(&self, spec: PassengerSpec) -> Result<PassengerRequest, DepotError> {
        self.resolve(spec, true).map(|(request, _)| request)
    }

    fn alias_for(&self, family: &str, arch: Arch) -> Option<String> {
        [format!("{family}-{}", arch.as_str()), family.to_string()]
            .into_iter()
            .find(|a| self.images.get(a).is_some_and(|i| i.platform.arch == arch))
    }

    fn with_alternatives(
        &self,
        mut request: PassengerRequest,
    ) -> Result<PassengerRequest, DepotError> {
        let family = request.image.clone();
        let mut found: Vec<Alternative> = Vec::new();
        for arch in [Arch::Amd64, Arch::Arm64] {
            if let Some(image) = self
                .alias_for(&family, arch)
                .filter(|a| !found.iter().any(|f| f.image == *a))
            {
                found.push(Alternative {
                    image,
                    platform: Platform { arch },
                });
            }
        }
        if found.len() < 2 {
            return Ok(request);
        }
        request.image = found[0].image.clone();
        request.platform = found[0].platform;
        request.alternatives = found;
        request.check()?;
        Ok(request)
    }

    pub fn admit_to_queue(
        &self,
        queue: &str,
        principal: &str,
        request: &PassengerRequest,
    ) -> Result<(), DepotError> {
        let Some(rules) = self.queues().remove(queue) else {
            return Ok(());
        };
        if !rules.submitters.is_empty() && !rules.submitters.iter().any(|s| s == principal) {
            return Err(DepotError::new(
                ErrorCode::PermissionDenied,
                format!(
                    "{principal} may not submit to queue {queue:?}; only the principals in queues.{queue}.submitters may"
                ),
            ));
        }
        if let Some(max) = &rules.max_cpu {
            let max =
                parse_cpu(max).map_err(|e| invalid(format!("queues.{queue}.max_cpu: {e}")))?;
            if request.resources.nano_cpus > max {
                return Err(DepotError::new(
                    ErrorCode::ResourceCapExceeded,
                    format!(
                        "cpu {} is over queues.{queue}.max_cpu of {}",
                        format_cpu(request.resources.nano_cpus),
                        format_cpu(max)
                    ),
                ));
            }
        }
        if let Some(max) = &rules.max_memory {
            let max =
                parse_bytes(max).map_err(|e| invalid(format!("queues.{queue}.max_memory: {e}")))?;
            if request.resources.memory_bytes > max {
                return Err(DepotError::new(
                    ErrorCode::ResourceCapExceeded,
                    format!(
                        "memory {} is over queues.{queue}.max_memory of {}",
                        format_memory(request.resources.memory_bytes),
                        format_memory(max)
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The coordinator's admission check; returns the approved image the alias names.
    pub fn admit(&self, request: &PassengerRequest) -> Result<&Image, DepotError> {
        request.check()?;
        let image = self
            .images
            .get(&request.image)
            .ok_or_else(|| unknown_image_alias(&request.image, &self.images))?;
        for alt in &request.alternatives {
            let approved = self
                .images
                .get(&alt.image)
                .ok_or_else(|| unknown_image_alias(&alt.image, &self.images))?;
            if approved.platform != alt.platform {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "image {:?} is built for {}, not {}",
                        alt.image,
                        approved.platform.arch.as_str(),
                        alt.platform.arch.as_str()
                    ),
                ));
            }
        }
        if image.platform != request.platform {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "image {:?} is built for {}, the passenger asks for {}: pass --platform {} or use an image built for {}",
                    request.image,
                    image.platform.arch.as_str(),
                    request.platform.arch.as_str(),
                    image.platform.arch.as_str(),
                    request.platform.arch.as_str()
                ),
            ));
        }
        request.resources.check_cap(&self.cap()?)?;
        if request.retries > self.limits.max_auto_retries {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "retries {} is over this fleet's limit of {} (limits.max_auto_retries)",
                    request.retries, self.limits.max_auto_retries
                ),
            ));
        }
        if let (Some(disk), Some(max)) = (request.disk_bytes, &self.limits.max_disk) {
            let max = parse_bytes(max).map_err(|e| invalid(format!("limits.max_disk: {e}")))?;
            if disk > max {
                return Err(DepotError::new(
                    ErrorCode::ResourceCapExceeded,
                    format!(
                        "disk {} is over this fleet's limit of {}",
                        format_bytes(disk),
                        format_bytes(max)
                    ),
                ));
            }
        }
        if let Some(reserve) = request.reserve_memory_bytes {
            check_reserve(
                request.resources.memory_bytes,
                reserve,
                self.fleet.max_memory_overcommit,
            )?;
        }
        if request.execution_timeout_seconds > self.limits.max_execution_timeout_seconds {
            return Err(DepotError::new(
                ErrorCode::ResourceCapExceeded,
                format!(
                    "execution timeout {}s is over this fleet's limit of {}s",
                    request.execution_timeout_seconds, self.limits.max_execution_timeout_seconds
                ),
            ));
        }
        Ok(image)
    }
}
