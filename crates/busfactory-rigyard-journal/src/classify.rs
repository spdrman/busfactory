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

pub fn classify_depot_code(code: u8, launch_confirmed: bool) -> Option<Classification> {
    let never_launched = || {
        if launch_confirmed {
            Classification::unknown(UnknownReason::BareCodeWithoutProof)
        } else {
            Classification::of(OutcomeClass::Rejected)
        }
    };
    match code {
        201 | 206 | 208 | 210 | 211 | 212 => Some(never_launched()),
        202 => Some(Classification::unknown(UnknownReason::DispatchAmbiguous)),
        203 | 204 | 205 | 207 => Some(Classification::unknown(UnknownReason::BareCodeWithoutProof)),
        _ => None,
    }
}

pub fn classify_depot_outcome(kind: &str) -> Classification {
    match kind {
        "succeeded" => Classification::of(OutcomeClass::Succeeded),
        "command_failed" => Classification::of(OutcomeClass::CommandFailed),
        "cancelled" => Classification::of(OutcomeClass::Cancelled),
        "timed_out" => Classification::of(OutcomeClass::TimedOut),
        "infrastructure_failed" => Classification::of(OutcomeClass::InfrastructureFailed),
        "unschedulable" => Classification::of(OutcomeClass::Rejected),
        _ => Classification::unknown(UnknownReason::ImportedUnknown),
    }
}

pub fn classify_offrig(
    code: u8,
    evidence: EndEvidence,
    report: Option<&RunReport>,
    ctx: AttemptContext,
) -> Classification {
    use OutcomeClass as C;
    let reserved = OFFRIG_RESERVED_CODES.contains(&code);
    let proven = matches!(
        evidence,
        EndEvidence::RuntimeReport | EndEvidence::RemoteAck
    );
    let ambiguous = Classification::unknown(UnknownReason::AmbiguousReservedCode);
    let raw = match report {
        None if reserved => ambiguous,
        None if code == 0 => Classification::of(C::Succeeded),
        None => Classification::of(C::CommandFailed),
        Some(report) => {
            let reported = report.command_exit_code;
            let own_exit = report.error_code.is_none() && reported == Some(i32::from(code));
            let after_launch = || {
                Classification::of(if ctx.launch_confirmed {
                    C::InfrastructureFailed
                } else {
                    C::Rejected
                })
            };
            match code {
                0 if report.error_code.is_none() && matches!(reported, None | Some(0)) => {
                    Classification::of(C::Succeeded)
                }
                0 => Classification::unknown(UnknownReason::BareCodeWithoutProof),
                124 if report.error_code.as_deref() == Some("writeback_conflict") => {
                    let class = match reported {
                        Some(0) => Classification::of(C::Succeeded),
                        Some(_) => Classification::of(C::CommandFailed),
                        None => Classification::unknown(UnknownReason::ReportMissing),
                    };
                    Classification {
                        write_back: Some(WriteBack::Conflict),
                        ..class
                    }
                }
                124 | 125 | 126 | 127 | 130 | 137 | 143 if own_exit && report.signal.is_none() => {
                    Classification::of(C::CommandFailed)
                }
                125 if report.error_code.is_some() => after_launch(),
                126 | 127
                    if matches!(
                        report.error_code.as_deref(),
                        Some("command_not_found" | "command_not_executable")
                    ) =>
                {
                    Classification::of(C::Rejected)
                }
                130 | 143 if ctx.cancel_requested && report.signal.is_some() => {
                    Classification::of(C::Cancelled)
                }
                130 | 143 => Classification::of(C::InfrastructureFailed),
                137 if ctx.deadline_kill => Classification::of(C::TimedOut),
                137 => Classification::of(C::InfrastructureFailed),
                124..=127 => ambiguous,
                _ if reported == Some(0) => {
                    Classification::unknown(UnknownReason::BareCodeWithoutProof)
                }
                _ if report.error_code.is_some() => after_launch(),
                _ => Classification::of(C::CommandFailed),
            }
        }
    };
    let needs_proof = !matches!(raw.class, C::Rejected | C::Unknown);
    if needs_proof && !proven {
        return Classification::unknown(UnknownReason::BareCodeWithoutProof);
    }
    raw
}
