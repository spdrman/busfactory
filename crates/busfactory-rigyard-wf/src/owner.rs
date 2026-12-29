use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::paths::write_atomic;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    Native,
    Rigyard,
}

impl Owner {
    pub fn other(self) -> Owner {
        match self {
            Owner::Native => Owner::Rigyard,
            Owner::Rigyard => Owner::Native,
        }
    }
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Owner::Native => "native",
            Owner::Rigyard => "rigyard",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Custody {
    pub owner: Owner,
    pub generation: u64,
    pub draining: bool,
}

pub fn file(state: &Path) -> PathBuf {
    state.join("owner.json")
}

pub fn read(state: &Path) -> Result<Option<Custody>, String> {
    let path = file(state);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{} cannot be read: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} cannot be read: {e}", path.display())),
    }
}

pub fn write(state: &Path, custody: &Custody) -> Result<(), String> {
    let text = serde_json::to_string(custody).map_err(|e| e.to_string())?;
    write_atomic(&file(state), text.as_bytes())
}

pub fn clear(state: &Path) -> Result<(), String> {
    match fs::remove_file(file(state)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}
