use crate::error::Result;
use crate::schema::{DispatchIntent, Evidence, Job, Outcome, TargetKind, UnknownReason};

impl Job {
    pub fn validate(&self) -> Result<()> {
        todo!("RY-04")
    }
}

impl DispatchIntent {
    pub fn validate(&self) -> Result<()> {
        todo!("RY-04")
    }
}

impl Outcome {
    pub fn unknown(_reason: UnknownReason) -> Self {
        todo!("RY-04")
    }

    pub fn validate(&self, _target: TargetKind, _launched: bool) -> Result<()> {
        todo!("RY-04")
    }
}

impl Evidence {
    pub fn validate(&self, _target: TargetKind, _launched: bool) -> Result<()> {
        todo!("RY-04")
    }
}
