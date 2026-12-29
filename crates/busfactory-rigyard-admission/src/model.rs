use std::fmt;

use busfactory_rigyard_journal::schema::{Arch, HostLimit, Job, Priority};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Tick = u64;

const GIB: u64 = 1 << 30;
const NANO: u64 = 1_000_000_000;

pub fn size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    if bytes != 0 && bytes.checked_rem(GIB) == Some(0) {
        format!("{} GiB", bytes / GIB)
    } else if bytes != 0 && bytes.checked_rem(MIB) == Some(0) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} bytes")
    }
}

pub fn cpus(nano: u64) -> String {
    let whole = nano / NANO;
    let milli = nano % NANO / 1_000_000;
    match (whole, milli) {
        (1, 0) => "1 CPU".into(),
        (_, 0) => format!("{whole} CPUs"),
        _ => format!("{whole}.{milli:03} CPUs"),
    }
}

pub fn gpus(count: u32) -> String {
    if count == 1 {
        "1 GPU".into()
    } else {
        format!("{count} GPUs")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub slots: u32,
    pub gpus: u32,
    pub devices: Vec<String>,
    pub requires: Vec<String>,
    pub host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub project: String,
    pub principal: String,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    pub job_id: Uuid,
    pub attempt: u32,
    pub who: Who,
    pub priority: Priority,
    pub request: Request,
}

impl Submission {
    pub fn from_job(job: &Job, attempt: u32) -> Self {
        let mut requires = Vec::new();
        let mut devices = Vec::new();
        if let Some(arch) = job.placement.platform {
            requires.push(match arch {
                Arch::Amd64 => "arch:amd64".to_owned(),
                Arch::Arm64 => "arch:arm64".to_owned(),
            });
        }
        for entry in &job.placement.requires {
            match entry.strip_prefix("device:") {
                Some(device) => devices.push(device.to_owned()),
                None => requires.push(entry.clone()),
            }
        }
        requires.sort();
        requires.dedup();
        devices.sort();
        devices.dedup();
        Self {
            job_id: job.job_id,
            attempt,
            who: Who {
                project: job.trust.project.clone(),
                principal: job.principal.name.clone(),
                agent: job.principal.client.clone().unwrap_or_default(),
            },
            priority: job.priority,
            request: Request {
                nano_cpus: job.resources.nano_cpus,
                memory_bytes: job.resources.memory_bytes,
                slots: 1,
                gpus: job.resources.gpus,
                devices,
                requires,
                host: job.placement.pinned_target.clone(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub machine_id: String,
    pub taken: Tick,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub gpus: u32,
    pub devices: Vec<String>,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeResult {
    Reported(Probe),
    Failed { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub slots: u32,
    pub headroom_nano_cpus: u64,
    pub headroom_memory_bytes: u64,
    pub max_probe_age: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fairness {
    pub aging_ticks: Tick,
    pub small_nano_cpus: u64,
    pub small_memory_bytes: u64,
}

impl Default for Fairness {
    fn default() -> Self {
        Self {
            aging_ticks: 120,
            small_nano_cpus: NANO,
            small_memory_bytes: 2 * GIB,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Constraint {
    Slots { need: u32, limit: u32 },
    Cpu { need: u64, allowed: u64 },
    Memory { need: u64, allowed: u64 },
    Gpus { need: u32, have: u32 },
    Device { name: String },
    Label { name: String },
}

impl Constraint {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Slots { .. } => "exceeds_slots",
            Self::Cpu { .. } => "exceeds_cpu",
            Self::Memory { .. } => "exceeds_memory",
            Self::Gpus { .. } => "exceeds_gpus",
            Self::Device { .. } => "device_missing",
            Self::Label { .. } => "label_missing",
        }
    }
}

impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Slots { need, limit } => write!(f, "needs {need} slots and the limit is {limit}"),
            Self::Cpu { need, allowed } => write!(
                f,
                "needs {}, the host allows {} after headroom",
                cpus(*need),
                cpus(*allowed)
            ),
            Self::Memory { need, allowed } => write!(
                f,
                "needs {}, the host allows {} after headroom",
                size(*need),
                size(*allowed)
            ),
            Self::Gpus { need, have } => {
                write!(f, "needs {}, the host has {}", gpus(*need), gpus(*have))
            }
            Self::Device { name } => write!(f, "needs device {name}, which the host does not have"),
            Self::Label { name } => {
                write!(f, "needs the label {name}, which the host does not carry")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub host: String,
    pub constraint: Constraint,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "host {}: {}", self.host, self.constraint)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    NeverProbed { alias: String },
    NoHost,
    ProbeStale { age: Tick, max: Tick },
    ProbeFailed { tick: Tick, error: String },
    Paused,
    SlotsFull { in_use: u32, limit: u32 },
    SlotsOverLimit { in_use: u32, limit: u32 },
    CpuBusy { need: u64, free: u64 },
    MemoryBusy { need: u64, free: u64 },
    GpusBusy { need: u32, free: u32 },
    DeviceBusy { name: String, holder: String },
    HeldForAged { job: Uuid, age: Tick },
}

impl Reason {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NeverProbed { .. } => "never_probed",
            Self::NoHost => "no_host",
            Self::ProbeStale { .. } => "probe_stale",
            Self::ProbeFailed { .. } => "probe_failed",
            Self::Paused => "paused",
            Self::SlotsFull { .. } => "slots_full",
            Self::SlotsOverLimit { .. } => "slots_over_limit",
            Self::CpuBusy { .. } => "cpu_busy",
            Self::MemoryBusy { .. } => "memory_busy",
            Self::GpusBusy { .. } => "gpus_busy",
            Self::DeviceBusy { .. } => "device_busy",
            Self::HeldForAged { .. } => "held_for_aged",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeverProbed { alias } => {
                write!(f, "no probe from {alias} yet, so its capacity is unknown")
            }
            Self::NoHost => write!(f, "no host has reported a probe yet"),
            Self::ProbeStale { age, max } => write!(
                f,
                "the last probe is {age} ticks old and the limit is {max}, so nothing new starts until a fresh one arrives"
            ),
            Self::ProbeFailed { tick, error } => write!(
                f,
                "the last probe failed at tick {tick} ({error}), so nothing new starts until one succeeds"
            ),
            Self::Paused => write!(f, "the slot limit is 0, so the host is paused"),
            Self::SlotsFull { in_use, limit } => {
                write!(f, "waiting for a slot, {in_use} of {limit} in use")
            }
            Self::SlotsOverLimit { in_use, limit } => write!(
                f,
                "the limit is {limit} and {in_use} slots are in use, so nothing new starts until fewer than {limit} run"
            ),
            Self::CpuBusy { need, free } => write!(
                f,
                "waiting for {}, {} free after headroom",
                cpus(*need),
                cpus(*free)
            ),
            Self::MemoryBusy { need, free } => write!(
                f,
                "waiting for {}, {} free after headroom",
                size(*need),
                size(*free)
            ),
            Self::GpusBusy { need, free } => {
                write!(f, "waiting for {}, {} free", gpus(*need), gpus(*free))
            }
            Self::DeviceBusy { name, holder } => {
                write!(f, "waiting for device {name}, held by {holder}")
            }
            Self::HeldForAged { job, age } => write!(
                f,
                "holding for job {job}, which has waited {age} ticks and takes the next free capacity"
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admitted {
    pub job_id: Uuid,
    pub attempt: u32,
    pub reservation_id: String,
    pub host_id: String,
    pub host_limit: HostLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Ready,
    Queued(Reason),
    Admitted(Admitted),
    Refused(Vec<Refusal>),
    Released,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostView {
    pub host_id: String,
    pub aliases: Vec<String>,
    pub probe_age: Option<Tick>,
    pub blocked: Option<Reason>,
    pub limits: Limits,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub gpus: u32,
    pub slots_in_use: u32,
    pub nano_cpus_free: u64,
    pub memory_free: u64,
    pub gpus_free: u32,
    pub devices_held: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub tick: Tick,
    pub kind: String,
    pub subject: String,
    pub detail: String,
}
