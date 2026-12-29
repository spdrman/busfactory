use std::fs;
use std::path::{Path, PathBuf};

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_admission::Ledger;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::admit::now;
use crate::paths::write_atomic;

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
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub granted: bool,
}

pub fn dir(state: &Path) -> PathBuf {
    state.join("holders")
}

fn file(state: &Path, reservation: &str) -> PathBuf {
    dir(state).join(format!("{}.json", reservation.replace('/', "-")))
}

pub fn start_time(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after) = text.rsplit_once(") ")?;
    after.split_whitespace().nth(19)?.parse().ok()
}

pub fn write(state: &Path, holder: &Holder) -> Result<(), String> {
    let text = serde_json::to_string(holder).map_err(|e| e.to_string())?;
    write_atomic(&file(state, &holder.reservation), text.as_bytes())
}

pub fn remove(state: &Path, reservation: &str) {
    let _ = fs::remove_file(file(state, reservation));
    let _ = fs::remove_dir(dir(state));
}

pub fn list(state: &Path) -> Vec<Holder> {
    let Ok(entries) = fs::read_dir(dir(state)) else {
        return Vec::new();
    };
    let mut found: Vec<Holder> = entries
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect();
    found.sort_by_key(|a| a.job);
    found
}

pub fn sweep(state: &Path, ledger: &mut Ledger, keep: &str) {
    for holder in list(state) {
        if holder.reservation == keep || holder.is_alive() {
            continue;
        }
        let tick = now();
        match ledger.status(holder.job, holder.attempt, tick) {
            Ok(Status::Queued(_) | Status::Ready) => {
                let _ = ledger.cancel(holder.job, holder.attempt, tick);
            }
            Ok(Status::Admitted(admitted)) => {
                let _ = ledger.release(&admitted.reservation_id, tick);
            }
            _ => {}
        }
        remove(state, &holder.reservation);
    }
}

impl Holder {
    pub fn is_alive(&self) -> bool {
        start_time(self.pid) == Some(self.start)
    }
}
