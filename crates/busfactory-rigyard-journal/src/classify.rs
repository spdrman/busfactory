use crate::schema::{EndEvidence, OutcomeClass, UnknownReason, WriteBack};

pub const DEPOT_WRAPPER_CODES: [u8; 12] =
    [201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212];
pub const OFFRIG_RESERVED_CODES: [u8; 7] = [124, 125, 126, 127, 130, 137, 143];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Classification {
    pub class: OutcomeClass,
    pub unknown_reason: Option<UnknownReason>,
    pub write_back: Option<WriteBack>,
}

impl Classification {
    pub fn of(class: OutcomeClass) -> Self {
        Self {
            class,
            unknown_reason: None,
            write_back: None,
        }
    }

    pub fn unknown(reason: UnknownReason) -> Self {
        Self {
            class: OutcomeClass::Unknown,
            unknown_reason: Some(reason),
            write_back: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    pub error_code: Option<String>,
    pub command_exit_code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttemptContext {
    pub launch_confirmed: bool,
    pub cancel_requested: bool,
    pub deadline_kill: bool,
}

pub fn classify_depot_code(_code: u8, _launch_confirmed: bool) -> Option<Classification> {
    todo!("RY-04")
}

pub fn classify_depot_outcome(_kind: &str) -> Classification {
    todo!("RY-04")
}

pub fn classify_offrig(
    _code: u8,
    _evidence: EndEvidence,
    _report: Option<&RunReport>,
    _ctx: AttemptContext,
) -> Classification {
    todo!("RY-04")
}
