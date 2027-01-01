use std::collections::BTreeMap;

use busfactory_rigyard_journal::schema::{AppliedLimits, OomEvidence};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::spec::Level;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ending {
    Exited { code: i32 },
    Signaled { signal: i32 },
    MemoryLimit { rss_bytes: u64, limit_bytes: u64 },
    PidsLimit { count: u32, limit: u32 },
    OomKilled { kills: u64 },
    Terminated { signal: i32 },
    ClientGone,
    Refused { reason: String },
    Failed { reason: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peaks {
    pub samples: u64,
    pub procs: u32,
    pub threads: u32,
    pub rss_bytes: u64,
    pub by_comm: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Oom {
    pub job_id: Uuid,
    pub evidence: OomEvidence,
    pub oom: u64,
    pub oom_kill: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub job_id: Uuid,
    pub attempt: u32,
    pub reservation_id: String,
    pub level: Level,
    pub required: Level,
    pub why_not_hard: Vec<String>,
    pub systemd: bool,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub pids_max: u32,
    pub jobs: u32,
    pub applied: Option<AppliedLimits>,
    pub ending: Ending,
    pub args: Vec<String>,
    pub bound_env: BTreeMap<String, String>,
    pub peaks: Peaks,
    pub connections: Vec<String>,
    pub stragglers: Vec<String>,
    pub leftover: u32,
    pub oom: Option<Oom>,
    pub released: bool,
    pub cgroup: Option<String>,
}
