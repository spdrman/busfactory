use std::path::{Path, PathBuf};

use serde::Deserialize;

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
    pub fn parse(_text: &str, _total: Option<u64>) -> Result<Machine, String> {
        Err("not built yet".into())
    }

    pub fn load(_file: &Path, _total: Option<u64>) -> Result<Machine, String> {
        Err("not built yet".into())
    }

    pub fn in_force(_file: &Path, _total: Option<u64>) -> (Machine, Option<String>) {
        (Machine::default(), Some("not built yet".into()))
    }

    pub fn effective(&self, _cores: usize, _total: Option<u64>) -> Effective {
        Effective {
            slots: 0,
            limit: None,
            reserve: 0,
        }
    }
}

pub fn total_memory() -> Option<u64> {
    None
}

pub fn cores() -> usize {
    1
}
