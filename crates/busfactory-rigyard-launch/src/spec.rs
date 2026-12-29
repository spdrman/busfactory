use std::fmt;
use std::path::PathBuf;

use busfactory_rigyard_admission::model::Tick;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    None,
    Reduced,
    Hard,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "none",
            Self::Reduced => "reduced",
            Self::Hard => "hard",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSpec {
    pub job_id: Uuid,
    pub attempt: u32,
    pub reservation_id: String,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub pids_max: Option<u32>,
    pub min_level: Level,
    pub command: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub ledger: Option<PathBuf>,
    pub now: Tick,
    pub workdir: PathBuf,
    pub cgroup_mount: PathBuf,
    pub proc_dir: PathBuf,
    pub grace_samples: u32,
}

impl LaunchSpec {
    pub fn jobs(&self) -> u32 {
        const NANO: u64 = 1_000_000_000;
        u32::try_from((self.nano_cpus / NANO).max(1)).unwrap_or(u32::MAX)
    }

    pub fn pids_limit(&self) -> u32 {
        const DEFAULT_PIDS_MAX: u32 = 1024;
        self.pids_max.unwrap_or(DEFAULT_PIDS_MAX)
    }

    pub fn name(&self) -> String {
        format!("rigyard-{}-{}", self.job_id, self.attempt)
    }
}
