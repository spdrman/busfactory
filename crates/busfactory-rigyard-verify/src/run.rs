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

pub fn read(_folder: &Path) -> Result<RunRecord> {
    todo!()
}

pub fn latest(_wave_results: &Path, _part: &str) -> Result<Option<String>> {
    todo!()
}
