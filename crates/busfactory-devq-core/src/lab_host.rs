use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

const GIB: u64 = 1 << 30;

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
    LabNeeds {
        arch: "amd64".into(),
        privileged: true,
        cpu_groups: vec![2, 4],
        memory_bytes: 6 * GIB,
        tmpfs_bytes: 2 * GIB,
        run_minutes: 20,
    }
}

pub fn cpuset(ids: &[u32]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < ids.len() {
        let mut j = i;
        while j + 1 < ids.len() && ids[j + 1] == ids[j] + 1 {
            j += 1;
        }
        parts.push(if i == j {
            ids[i].to_string()
        } else {
            format!("{}-{}", ids[i], ids[j])
        });
        i = j + 1;
    }
    parts.join(",")
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

fn refusal_reason(
    needs: &LabNeeds,
    candidate: &Candidate,
    today: &str,
    one_off_privileged_ok: bool,
) -> Result<HostProbe, String> {
    let policy = &candidate.policy;
    if let Some(exclusion) = &policy.excluded {
        let ended = exclusion.until.as_deref().is_some_and(|until| {
            until.len() == 10 && until.as_bytes()[4] == b'-' && until <= today
        });
        if !ended {
            return Err(match &exclusion.until {
                Some(until) => format!("excluded until {until} ({})", exclusion.reason),
                None => format!("excluded ({})", exclusion.reason),
            });
        }
    }
    if needs.privileged && !policy.privileged_lab && !one_off_privileged_ok {
        return Err("privileged lab not agreed for this host".into());
    }
    let probe = candidate
        .probe
        .clone()
        .map_err(|e| format!("probe failed: {e}"))?;
    if probe.arch != needs.arch {
        return Err(format!("arch {}, the lab needs {}", probe.arch, needs.arch));
    }
    let cpus: u32 = needs.cpu_groups.iter().sum();
    if (probe.free_cpus.len() as u32) < cpus {
        return Err(format!(
            "needs {cpus} free CPUs, has {} after guards",
            probe.free_cpus.len()
        ));
    }
    if probe.free_memory_bytes < needs.memory_bytes {
        return Err(format!(
            "needs {} free memory, has {}",
            gib(needs.memory_bytes),
            gib(probe.free_memory_bytes)
        ));
    }
    Ok(probe)
}

pub fn choose(
    needs: &LabNeeds,
    candidates: &[Candidate],
    today: &str,
    one_off_privileged_ok: bool,
) -> Result<Choice, Vec<Refusal>> {
    let mut fits: Vec<(&Candidate, HostProbe)> = Vec::new();
    let mut refusals = Vec::new();
    for candidate in candidates {
        match refusal_reason(needs, candidate, today, one_off_privileged_ok) {
            Ok(probe) => fits.push((candidate, probe)),
            Err(reason) => refusals.push(Refusal {
                host: candidate.policy.name.clone(),
                reason,
            }),
        }
    }
    let best = fits
        .iter()
        .enumerate()
        .max_by_key(|(i, (_, p))| {
            (
                p.free_cpus.len(),
                p.free_memory_bytes,
                std::cmp::Reverse(*i),
            )
        })
        .map(|(i, _)| i);
    let Some(best) = best else {
        return Err(refusals);
    };
    let (candidate, probe) = &fits[best];
    let total: u32 = needs.cpu_groups.iter().sum();
    let mut take = probe.free_cpus.clone();
    take.sort_unstable();
    let mut rest = take.split_off(take.len() - total as usize);
    let mut cpu_sets = Vec::new();
    for group in &needs.cpu_groups {
        let tail = rest.split_off(*group as usize);
        cpu_sets.push(cpuset(&rest));
        rest = tail;
    }
    Ok(Choice {
        host: candidate.policy.name.clone(),
        cpu_sets,
        why: format!(
            "{}: {} free CPUs, {} free memory, {} arch",
            candidate.policy.name,
            probe.free_cpus.len(),
            gib(probe.free_memory_bytes),
            probe.arch
        ),
    })
}

fn one() -> u32 {
    1
}

fn four() -> u64 {
    4
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostEntry {
    pub class: String,
    #[serde(default)]
    pub privileged_lab: bool,
    pub excluded: Option<Exclusion>,
    pub docker: Option<String>,
    #[serde(default = "one")]
    pub guard_cpus: u32,
    #[serde(default = "four")]
    pub guard_memory_gib: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    pub hosts: BTreeMap<String, HostEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockerInfo {
    pub arch: String,
    pub cpus: u32,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Busy {
    pub pinned_cpus: BTreeSet<u32>,
    pub quota_cpus: f64,
    pub memory_bytes: u64,
}

impl Inventory {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let _ = text;
        todo!()
    }

    pub fn policy(&self, name: &str) -> Option<HostPolicy> {
        let _ = name;
        todo!()
    }
}

pub fn exclusion_active(exclusion: &Exclusion, today: &str) -> bool {
    let _ = (exclusion, today);
    todo!()
}

pub fn parse_cpuset(text: &str) -> Vec<u32> {
    let _ = text;
    todo!()
}

pub fn parse_docker_info(json: &str) -> Result<DockerInfo, String> {
    let _ = json;
    todo!()
}

pub fn parse_busy(inspect_json: &str) -> Result<Busy, String> {
    let _ = inspect_json;
    todo!()
}

pub fn host_probe(
    info: &DockerInfo,
    busy: &Busy,
    guard_cpus: u32,
    guard_memory_bytes: u64,
) -> HostProbe {
    let _ = (info, busy, guard_cpus, guard_memory_bytes);
    todo!()
}

pub fn env_lines(choice: &Choice, docker: Option<&str>, agreed_in_inventory: bool) -> String {
    let _ = (choice, docker, agreed_in_inventory);
    todo!()
}
