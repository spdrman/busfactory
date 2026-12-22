use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::resources::ResourceRequest;

/// `linux/amd64` is qualified first; `linux/arm64` is accepted but not qualified yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    #[default]
    Amd64,
    Arm64,
}

/// Jobs run in Linux containers only, so the platform is the CPU architecture.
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
pub struct NodeLoad {
    pub cpu_pct: u32,
    pub io_pct: u32,
    pub memory_pct: u32,
    pub load1_x100: u32,
}

impl NodeLoad {
    pub fn from_proc(_cpu: &str, _io: &str, _memory: &str, _loadavg: &str) -> Option<Self> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkerInfo {
    pub id: String,
    pub hostname: String,
    pub platform: Platform,
    /// Carries the pool's opt-in node label.
    pub eligible: bool,
    pub availability: Availability,
    /// What Docker advertises for the node.
    pub total: ResourceRequest,
    /// Declared reservations of the tasks placed on it, never measured use. `None` is unknown.
    pub reserved: Option<ResourceRequest>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<NodeLoad>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<ResourceRequest>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hosts_coordinator: bool,
}

impl WorkerInfo {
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

    /// Could this worker hold the job if it were otherwise empty?
    pub fn could_fit(&self, want: &ResourceRequest, platform: Platform) -> bool {
        self.eligible && self.platform == platform && want.fits(&self.total)
    }
}
