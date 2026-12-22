use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub struct LabNeeds {
    pub arch: String,
    pub privileged: bool,
    pub cpu_groups: Vec<u32>,
    pub memory_bytes: u64,
    pub tmpfs_bytes: u64,
    pub run_minutes: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exclusion {
    pub reason: String,
    pub until: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostPolicy {
    pub name: String,
    pub class: String,
    #[serde(default)]
    pub privileged_lab: bool,
    pub excluded: Option<Exclusion>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostProbe {
    pub arch: String,
    pub free_cpus: Vec<u32>,
    pub free_memory_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub policy: HostPolicy,
    pub probe: Result<HostProbe, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub host: String,
    pub cpu_sets: Vec<String>,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub host: String,
    pub reason: String,
}

pub fn lab_needs() -> LabNeeds {
    todo!()
}

pub fn cpuset(ids: &[u32]) -> String {
    let _ = ids;
    todo!()
}

pub fn choose(
    needs: &LabNeeds,
    candidates: &[Candidate],
    today: &str,
    one_off_privileged_ok: bool,
) -> Result<Choice, Vec<Refusal>> {
    let _ = (needs, candidates, today, one_off_privileged_ok);
    todo!()
}
