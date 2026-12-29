use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enabled {
    pub root: PathBuf,
    pub admit: PathBuf,
    pub settings: PathBuf,
    pub existed: bool,
    pub written_sha: String,
    pub inserted: String,
}

pub fn is_on(_state: &Path, _project: &str) -> bool {
    false
}

pub fn enabled(_state: &Path) -> Vec<Enabled> {
    Vec::new()
}

pub fn enable(
    _state: &Path,
    _machine_toml: &Path,
    _root: &Path,
    _admit: &Path,
) -> Result<Enabled, String> {
    Err("not built yet".into())
}

pub fn disable(_state: &Path, _machine_toml: &Path, _root: &Path) -> Result<Vec<String>, String> {
    Err("not built yet".into())
}
