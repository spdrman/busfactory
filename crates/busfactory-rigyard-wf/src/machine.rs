use std::path::{Path, PathBuf};

use serde::Deserialize;

const GB: u64 = 1 << 30;
const MOST_SLOTS: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Machine {
    pub memory_gb: u64,
    pub slots: usize,
    pub reserve_gb: Option<u64>,
    #[serde(rename = "project")]
    pub projects: Vec<Protected>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protected {
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effective {
    pub slots: u32,
    pub limit: Option<u64>,
    pub reserve: u64,
}

impl Machine {
    pub fn parse(text: &str, total: Option<u64>) -> Result<Machine, String> {
        let machine: Machine = toml::from_str(text).map_err(|e| e.to_string())?;
        machine.check(total)?;
        Ok(machine)
    }

    pub fn load(file: &Path, total: Option<u64>) -> Result<Machine, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => {
                Machine::parse(&text, total).map_err(|e| format!("{}: {e}", file.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Machine::default()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    pub fn in_force(file: &Path, total: Option<u64>) -> (Machine, Option<String>) {
        match Machine::load(file, total) {
            Ok(machine) => (machine, None),
            Err(why) => (Machine::default(), Some(why)),
        }
    }

    fn check(&self, total: Option<u64>) -> Result<(), String> {
        if let Some(most) = total
            .map(|bytes| bytes.div_ceil(GB))
            .filter(|most| self.memory_gb > *most)
        {
            return Err(format!(
                "memory_gb = {}: this computer has only {most} GB",
                self.memory_gb
            ));
        }
        let reserve = self.reserve_of(total);
        if let Some(limit) = self.limit_of(total).filter(|limit| *limit <= reserve) {
            return Err(match self.memory_gb {
                0 => format!(
                    "reserve_gb: the memory limit is {} here, so there would never be room",
                    shown(limit)
                ),
                gb => format!(
                    "memory_gb = {gb} is not above reserve_gb = {}: there would never be room",
                    shown(reserve)
                ),
            });
        }
        if self.slots > MOST_SLOTS {
            return Err(format!("slots = {}: want {MOST_SLOTS} at most", self.slots));
        }
        for project in &self.projects {
            if !project.path.is_absolute() {
                return Err(format!(
                    "[[project]] path = {:?}: want an absolute path",
                    project.path.display().to_string()
                ));
            }
        }
        Ok(())
    }

    fn limit_of(&self, total: Option<u64>) -> Option<u64> {
        const SHARE: u64 = 70;
        match self.memory_gb {
            0 => total.map(|total| total / 100 * SHARE),
            gb => Some(gb.saturating_mul(GB)),
        }
    }

    fn reserve_of(&self, total: Option<u64>) -> u64 {
        const RESERVE: u64 = 2 * GB;
        match self.reserve_gb {
            Some(gb) => gb.saturating_mul(GB),
            None => total.map_or(RESERVE, |total| RESERVE.min(total / 4)),
        }
    }

    pub fn effective(&self, cores: usize, total: Option<u64>) -> Effective {
        let slots = match self.slots {
            0 => cores.max(1),
            n => n,
        };
        Effective {
            slots: u32::try_from(slots).unwrap_or(u32::MAX),
            limit: self.limit_of(total),
            reserve: self.reserve_of(total),
        }
    }
}

pub fn shown(bytes: u64) -> String {
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else {
        format!("{} MB", bytes >> 20)
    }
}

pub fn total_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let rest = text
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let kb: u64 = rest.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kb.checked_mul(1024)
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}
