use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub name: String,
    pub run: String,
    pub exit: i32,
    pub seconds: f64,
    pub warnings: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub part: String,
    pub commit: String,
    pub branch: Option<String>,
    pub dirty: bool,
    pub wave: String,
    pub start: u64,
    pub end: Option<u64>,
    pub exit: Option<i32>,
    pub steps: Vec<StepRecord>,
}

pub fn read(folder: &Path) -> Result<RunRecord> {
    let text = fs::read_to_string(folder.join("run.json"))?;
    Ok(serde_json::from_str(&text)?)
}

pub fn latest(wave_results: &Path, part: &str) -> Result<Option<String>> {
    let prefix = format!("gate-{part}");
    let numbered = format!("{prefix}-");
    let mut best: Option<(u64, String)> = None;
    for entry in fs::read_dir(wave_results)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_part = name == prefix
            || name
                .strip_prefix(&numbered)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_part {
            continue;
        }
        let Ok(record) = read(&entry.path()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(start, _)| record.start > *start) {
            best = Some((record.start, name));
        }
    }
    Ok(best.map(|(_, name)| name))
}
