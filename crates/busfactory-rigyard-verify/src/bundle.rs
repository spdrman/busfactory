use busfactory_rigyard_journal::schema::{Digest, SchemaVersion, Toolchain};
use busfactory_rigyard_journal::Journal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Result;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub input: Digest,
    pub commit: String,
    pub policy: Digest,
    pub steps: Vec<String>,
    pub toolchain: Toolchain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEntry {
    pub name: String,
    pub command: String,
    pub job_id: Uuid,
    pub attempt_id: Uuid,
    pub receipt_revision: u32,
    pub receipt_digest: Digest,
    pub warnings: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFacts {
    pub folder: String,
    pub start_ms: u64,
    pub ended: bool,
    pub exit: Option<i32>,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub schema_version: SchemaVersion,
    pub wave: String,
    pub part: String,
    pub run: RunFacts,
    pub binding: Binding,
    pub steps: Vec<StepEntry>,
    pub digest: Option<Digest>,
}

impl StepEntry {
    pub fn from_latest(
        _journal: &Journal,
        _attempt_id: Uuid,
        _name: &str,
        _command: &str,
        _warnings: u32,
    ) -> Result<Self> {
        todo!()
    }
}

impl Bundle {
    pub fn seal(self) -> Result<Self> {
        todo!()
    }

    pub fn verify(&self) -> Result<()> {
        todo!()
    }

    pub fn read(_text: &str) -> Result<Self> {
        todo!()
    }

    pub fn to_text(&self) -> Result<String> {
        todo!()
    }
}
