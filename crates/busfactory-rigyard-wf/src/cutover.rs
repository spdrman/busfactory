use std::path::Path;
use std::time::Duration;

use crate::owner::Owner;

pub struct Run<'a> {
    pub state: &'a Path,
    pub machine_toml: &'a Path,
    pub drain_wait: Duration,
    pub kill_at: Option<u32>,
}

pub enum Gate {
    Legacy,
    Native,
    Rigyard(u64),
    Wait(String),
    Heal,
    Lost(String),
}

pub fn gate(_state: &Path) -> Gate {
    Gate::Legacy
}

pub fn cutover(_run: &mut Run, _to: Owner, _admit: &Path) -> Result<String, String> {
    Err("not implemented".into())
}

pub fn recover(_run: &mut Run) -> Result<String, String> {
    Err("not implemented".into())
}

pub fn rollback(_run: &mut Run) -> Result<String, String> {
    Err("not implemented".into())
}

pub fn describe(_state: &Path) -> Option<String> {
    None
}
