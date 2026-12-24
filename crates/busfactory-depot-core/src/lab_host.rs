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
        let inventory: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if inventory.hosts.is_empty() {
            return Err("the inventory lists no hosts".into());
        }
        Ok(inventory)
    }

    pub fn policy(&self, name: &str) -> Option<HostPolicy> {
        let host = self.hosts.get(name)?;
        Some(HostPolicy {
            name: name.to_string(),
            class: host.class.clone(),
            privileged_lab: host.privileged_lab,
            excluded: host.excluded.clone(),
        })
    }
}

pub fn exclusion_active(exclusion: &Exclusion, today: &str) -> bool {
    match exclusion.until.as_deref() {
        Some(until) if until.len() == 10 && until.as_bytes()[4] == b'-' => until > today,
        _ => true,
    }
}

pub fn parse_cpuset(text: &str) -> Vec<u32> {
    let mut ids = Vec::new();
    for part in text.split(',').filter(|p| !p.is_empty()) {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        match (from.trim().parse::<u32>(), to.trim().parse::<u32>()) {
            (Ok(from), Ok(to)) if from <= to => ids.extend(from..=to),
            _ => return Vec::new(),
        }
    }
    ids
}

pub fn parse_docker_info(json: &str) -> Result<DockerInfo, String> {
    let info: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let arch = match info["Architecture"].as_str() {
        Some("x86_64") => "amd64",
        Some("aarch64") => "arm64",
        Some(other) => other,
        None => return Err("docker info has no Architecture".into()),
    };
    Ok(DockerInfo {
        arch: arch.to_string(),
        cpus: info["NCPU"].as_u64().ok_or("docker info has no NCPU")? as u32,
        memory_bytes: info["MemTotal"]
            .as_u64()
            .ok_or("docker info has no MemTotal")?,
    })
}

pub fn parse_busy(inspect_json: &str) -> Result<Busy, String> {
    let containers: serde_json::Value =
        serde_json::from_str(inspect_json).map_err(|e| e.to_string())?;
    let mut busy = Busy::default();
    for container in containers
        .as_array()
        .ok_or("expected a list of containers")?
    {
        let host = &container["HostConfig"];
        busy.pinned_cpus.extend(parse_cpuset(
            host["CpusetCpus"].as_str().unwrap_or_default(),
        ));
        busy.quota_cpus += host["NanoCpus"].as_u64().unwrap_or(0) as f64 / 1e9;
        busy.memory_bytes += host["Memory"].as_u64().unwrap_or(0);
    }
    Ok(busy)
}

pub fn host_probe(
    info: &DockerInfo,
    busy: &Busy,
    guard_cpus: u32,
    guard_memory_bytes: u64,
) -> HostProbe {
    let unpinned: Vec<u32> = (0..info.cpus)
        .filter(|id| !busy.pinned_cpus.contains(id))
        .collect();
    let held_back = busy.quota_cpus.ceil() as usize + guard_cpus as usize;
    HostProbe {
        arch: info.arch.clone(),
        free_cpus: unpinned.into_iter().skip(held_back).collect(),
        free_memory_bytes: info
            .memory_bytes
            .saturating_sub(busy.memory_bytes)
            .saturating_sub(guard_memory_bytes),
    }
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn env_lines(choice: &Choice, docker: Option<&str>, agreed_in_inventory: bool) -> String {
    let mut lines = vec![format!("DEPOT_LAB_HOST={}", quoted(&choice.host))];
    if let Some(docker) = docker {
        lines.push(format!("DEPOT_LAB_DOCKER={}", quoted(docker)));
    }
    for (name, set) in ["DEPOT_LAB_CPUSET_A", "DEPOT_LAB_CPUSET_B"]
        .iter()
        .zip(&choice.cpu_sets)
    {
        lines.push(format!("{name}={}", quoted(set)));
    }
    if agreed_in_inventory {
        lines.push("DEPOT_LAB_PRIVILEGED_OK=1".to_string());
    }
    lines.join("\n") + "\n"
}
