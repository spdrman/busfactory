use busfactory_rigyard_journal::Journal;

use crate::bundle::Bundle;
use crate::facts::Facts;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    BundleTampered,
    UnsupportedSchema {
        found: String,
    },
    RunNotFinished,
    RunFailed {
        exit: Option<i32>,
    },
    RunDirty,
    InputChanged,
    WorktreeDirty,
    PolicyChanged,
    StepListChanged {
        missing: Vec<String>,
        extra: Vec<String>,
    },
    StepMissing {
        step: String,
    },
    ToolchainChanged,
    NotLatestRun {
        latest: String,
    },
    ReceiptMissing {
        step: String,
    },
    ReceiptTampered {
        step: String,
    },
    ReceiptRevised {
        step: String,
        bound: u32,
        latest: u32,
    },
    ReceiptInputMismatch {
        step: String,
    },
    AttemptSuperseded {
        step: String,
        latest: u32,
    },
    StepNotSucceeded {
        step: String,
        class: String,
    },
    StepWarnings {
        step: String,
        warnings: u32,
    },
    StepHeld {
        step: String,
    },
}

impl Rejection {
    pub fn code(&self) -> &'static str {
        todo!()
    }

    pub fn text(&self) -> String {
        todo!()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Rejected(Vec<Rejection>),
}

pub fn recheck(
    _journal: &Journal,
    _bundle: &Bundle,
    _now: &Facts,
    _latest_run: Option<&str>,
) -> Verdict {
    todo!()
}
