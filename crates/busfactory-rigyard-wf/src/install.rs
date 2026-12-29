use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const PIN: &str = "709816c7d34da9d44b962ac74896719bfb0a7aa1";

pub const PATCH: &str = include_str!("../patch/wave-factory-admit.patch");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub pin: String,
    pub patch_sha: String,
    pub patched_sha: String,
    pub unpatched_sha: Option<String>,
    pub bin: PathBuf,
    pub unpatched: Option<PathBuf>,
}

pub fn sha256_file(_path: &Path) -> Result<String, String> {
    Err("not built yet".into())
}

pub fn prepare(_source: &Path, _build: &Path) -> Result<(), String> {
    Err("not built yet".into())
}

pub fn install(
    _source: &Path,
    _bin: &Path,
    _target_dir: &Path,
    _state: &Path,
) -> Result<Record, String> {
    Err("not built yet".into())
}

pub fn uninstall(_state: &Path) -> Result<String, String> {
    Err("not built yet".into())
}

pub fn record(_state: &Path) -> Option<Record> {
    None
}
