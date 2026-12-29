use busfactory_rigyard_journal::canon::{body_digest, read_record};
use busfactory_rigyard_journal::schema::{Digest, SchemaVersion, Toolchain};
use busfactory_rigyard_journal::Journal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, Result};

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
        journal: &Journal,
        attempt_id: Uuid,
        name: &str,
        command: &str,
        warnings: u32,
    ) -> Result<Self> {
        let receipts = journal.receipts(attempt_id)?;
        let latest = receipts
            .last()
            .ok_or_else(|| Error::Refused(format!("attempt {attempt_id} has no receipt")))?;
        let receipt_digest = latest
            .digest
            .clone()
            .ok_or_else(|| Error::Refused(format!("a receipt of {attempt_id} is not sealed")))?;
        Ok(Self {
            name: name.into(),
            command: command.into(),
            job_id: latest.job_id,
            attempt_id,
            receipt_revision: latest.revision,
            receipt_digest,
            warnings,
        })
    }
}

impl Bundle {
    pub fn seal(mut self) -> Result<Self> {
        self.digest = None;
        self.digest = Some(body_digest(&serde_json::to_value(&self)?)?);
        Ok(self)
    }

    pub fn verify(&self) -> Result<()> {
        let actual = body_digest(&serde_json::to_value(self)?)?;
        if self.digest.as_ref() == Some(&actual) {
            Ok(())
        } else {
            Err(Error::Refused(
                "the bundle's digest does not match its content".into(),
            ))
        }
    }

    pub fn read(text: &str) -> Result<Self> {
        Ok(read_record(text)?)
    }

    pub fn to_text(&self) -> Result<String> {
        Ok(format!("{}\n", serde_json::to_string_pretty(self)?))
    }
}
