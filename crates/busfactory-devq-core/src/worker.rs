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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Gpus::is_none")]
    pub gpus: Gpus,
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
                let error = (cards.len() < expected as usize).then(|| {
                    format!("the card query listed {} of {expected} cards", cards.len())
                });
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

impl WorkerInfo {
    /// Could this worker hold the job if it were otherwise empty?
    pub fn could_fit(
        &self,
        want: &ResourceRequest,
        platform: Platform,
        requires: &[String],
        gpus: u32,
    ) -> bool {
        self.eligible
            && self.platform == platform
            && want.fits(&self.total)
            && self.gpus.total >= gpus
            && self.missing(requires).next().is_none()
    }

    pub fn missing<'a>(&'a self, requires: &'a [String]) -> impl Iterator<Item = &'a String> {
        requires.iter().filter(|r| !self.labels.contains(r))
    }
}
