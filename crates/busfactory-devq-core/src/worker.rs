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
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<DiskInfo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiskInfo {
    pub budget: Option<u64>,
    pub reserved: u64,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

impl DiskInfo {
    pub fn below_floor(&self, percent: u8, bytes: u64) -> Option<String> {
        None
    }
}

pub fn disk_from_labels(labels: &std::collections::HashMap<String, String>) -> Option<DiskInfo> {
    None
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
            .get("devq.reason")
            .map_or(default, String::as_str)
            .to_string(),
    )
}

impl WorkerInfo {
    pub fn display_name(&self) -> &str {
        self.host.as_deref().unwrap_or(&self.hostname)
    }

    /// Could this worker hold the job if it were otherwise empty?
    pub fn could_fit(&self, want: &ResourceRequest, platform: Platform) -> bool {
        self.eligible && self.platform == platform && want.fits(&self.total)
    }
}
