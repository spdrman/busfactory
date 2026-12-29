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
        todo!()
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
        todo!()
    }

    pub fn release(&self, lane: &Lane) {
        todo!()
    }
}
