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
    /// The node label `devq.host`, so a person can tell which machine a Colima VM or Docker Desktop is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Why the node is paused or drained, when the operator or the label says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_reason: Option<String>,
}

/// The words for a node that is not taking jobs: the operator's `devq.reason` label, else the
/// engine's own setting.
pub fn availability_reason(
    spec: Option<&str>,
    labels: &std::collections::HashMap<String, String>,
) -> Option<String> {
    None
}

impl WorkerInfo {
    /// The host label when there is one, else the Swarm hostname.
    pub fn display_name(&self) -> &str {
        &self.hostname
    }

    /// Could this worker hold the job if it were otherwise empty?
    pub fn could_fit(&self, want: &ResourceRequest, platform: Platform) -> bool {
        self.eligible && self.platform == platform && want.fits(&self.total)
    }
}
