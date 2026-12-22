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
}

impl WorkerInfo {
    /// Could this worker hold the job if it were otherwise empty?
    pub fn could_fit(&self, want: &ResourceRequest, platform: Platform) -> bool {
        self.eligible && self.platform == platform && want.fits(&self.total)
    }
}
