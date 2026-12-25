use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Why {
    First,
    Changed(Vec<String>),
    Unreadable(String),
    Project(String),
}

impl Why {
    pub fn refusal(&self, route: &str) -> String {
        format!("{route}")
    }
}

#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
}

impl Approvals {
    pub fn in_state(state: &Path) -> Self {
        Self {
            file: state.join("live").join("approvals.json"),
        }
    }

    pub fn check(&self, _project: &Path, _plan: &Value) -> Result<(), Why> {
        Ok(())
    }

    pub fn grant(&self, _project: &Path, _plan: &Value) -> io::Result<()> {
        let _ = &self.file;
        Ok(())
    }

    pub fn review(&self, _project: &Path, _plan: &Value) -> String {
        String::new()
    }
}

pub fn needs_approval(_plan: &Value) -> bool {
    false
}
