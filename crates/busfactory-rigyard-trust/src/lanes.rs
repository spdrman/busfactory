use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::error::{Refusal, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lane {
    pub project: String,
    pub name: String,
    pub work: PathBuf,
    pub tmp: PathBuf,
    pub data: PathBuf,
    pub ports: Range<u16>,
}

impl Lane {
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            ("TMPDIR".into(), self.tmp.display().to_string()),
            ("RIGYARD_LANE_DATA".into(), self.data.display().to_string()),
            ("RIGYARD_PORT_FIRST".into(), self.ports.start.to_string()),
            ("RIGYARD_PORT_LAST".into(), (self.ports.end - 1).to_string()),
        ]
    }
}

pub struct Lanes {
    pub root: PathBuf,
    pub first_port: u16,
    pub block: u16,
    pub blocks: u16,
    live: Mutex<BTreeMap<(String, String), u16>>,
}

fn plain(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Lanes {
    pub fn new(root: PathBuf, first_port: u16, block: u16, blocks: u16) -> Self {
        Self {
            root,
            first_port,
            block,
            blocks,
            live: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn claim(&self, project: &str, name: &str) -> Result<Lane> {
        for part in [project, name] {
            if !plain(part) {
                return Err(Refusal::BadPath(part.into()));
            }
        }
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = (project.to_string(), name.to_string());
        if live.contains_key(&key) {
            return Err(Refusal::LaneBusy(name.into()));
        }
        let taken: Vec<u16> = live.values().copied().collect();
        let index = (0..self.blocks)
            .find(|index| !taken.contains(index))
            .ok_or(Refusal::PortsExhausted)?;
        let first = u32::from(self.first_port) + u32::from(index) * u32::from(self.block);
        let last = first + u32::from(self.block);
        let ports = u16::try_from(first)
            .ok()
            .zip(u16::try_from(last).ok())
            .map(|(start, end)| start..end)
            .ok_or(Refusal::PortsExhausted)?;
        let home = self.root.join(project).join(name);
        let lane = Lane {
            project: project.into(),
            name: name.into(),
            work: home.join("work"),
            tmp: home.join("tmp"),
            data: home.join("data"),
            ports,
        };
        for dir in [&lane.work, &lane.tmp, &lane.data] {
            fs::create_dir_all(dir)?;
        }
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
        live.insert(key, index);
        Ok(lane)
    }

    pub fn release(&self, lane: &Lane) {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(lane.project.clone(), lane.name.clone()));
    }
}
