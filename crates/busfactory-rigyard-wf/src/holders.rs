use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub start: u64,
    pub job: Uuid,
    pub attempt: u32,
    pub reservation: String,
    pub what: String,
    pub kind: String,
    pub project: String,
    pub agent: String,
}

pub fn dir(state: &Path) -> PathBuf {
    state.join("holders")
}

pub fn start_time(_pid: u32) -> Option<u64> {
    None
}

pub fn write(_state: &Path, _holder: &Holder) -> Result<(), String> {
    Err("not built yet".into())
}

pub fn remove(_state: &Path, _reservation: &str) {}

pub fn list(_state: &Path) -> Vec<Holder> {
    Vec::new()
}

impl Holder {
    pub fn is_alive(&self) -> bool {
        true
    }
}
