use std::fmt;

pub const USAGE: u8 = 220;
pub const STATE: u8 = 221;
pub const REFUSED: u8 = 222;
pub const CANCELLED: u8 = 223;
pub const QUEUE_EXPIRED: u8 = 224;
pub const LAUNCH_FAILED: u8 = 225;
pub const PROTECTION_REFUSED: u8 = 226;
pub const OUTCOME_UNKNOWN: u8 = 227;
pub const RETRY_AMBIGUOUS: u8 = 228;
pub const ROUTE: u8 = 229;
pub const NOT_FOUND: u8 = 230;
pub const DOCTOR: u8 = 231;
pub const WAIT_EXPIRED: u8 = 232;
pub const TIMED_OUT: u8 = 233;

pub const TABLE: &[(u8, &str, &str)] = &[
    (
        USAGE,
        "usage",
        "bad arguments or a request the command cannot make sense of",
    ),
    (
        STATE,
        "state",
        "the journal or the ledger could not be opened or written",
    ),
    (
        REFUSED,
        "refused",
        "no host can ever run the job; the constraint is named",
    ),
    (
        CANCELLED,
        "cancelled",
        "the job was cancelled before it ended",
    ),
    (
        QUEUE_EXPIRED,
        "queue_expired",
        "the job waited longer than its queue timeout and was cancelled",
    ),
    (
        LAUNCH_FAILED,
        "launch_failed",
        "the command did not complete: it never started (the launcher failed or the rig could not be reached, so nothing ran) or the launcher lost it and stopped it; an end that is not proven is 227",
    ),
    (
        PROTECTION_REFUSED,
        "protection_refused",
        "the job needs a protection level this host cannot give; nothing started",
    ),
    (
        OUTCOME_UNKNOWN,
        "outcome_unknown",
        "the end of the job is not proven; it is held and never retried by itself",
    ),
    (
        RETRY_AMBIGUOUS,
        "retry_ambiguous",
        "retry refused because the earlier attempt may already have had effects",
    ),
    (
        ROUTE,
        "route",
        "installing or removing the opt-in routing failed or found a changed file",
    ),
    (NOT_FOUND, "not_found", "no such job"),
    (DOCTOR, "doctor", "doctor found a problem"),
    (
        WAIT_EXPIRED,
        "wait_expired",
        "wait gave up first; the job goes on",
    ),
    (TIMED_OUT, "timed_out", "the job hit its execution timeout"),
];

#[derive(Debug)]
pub struct Fail {
    pub code: u8,
    pub message: String,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<busfactory_rigyard_journal::Error> for Fail {
    fn from(e: busfactory_rigyard_journal::Error) -> Self {
        match e {
            busfactory_rigyard_journal::Error::NotFound(m) => Self::new(NOT_FOUND, m),
            busfactory_rigyard_journal::Error::Invalid(m) => Self::new(USAGE, m),
            other => Self::new(STATE, other.to_string()),
        }
    }
}

impl From<busfactory_rigyard_admission::Error> for Fail {
    fn from(e: busfactory_rigyard_admission::Error) -> Self {
        match e {
            busfactory_rigyard_admission::Error::NotFound(m) => Self::new(NOT_FOUND, m),
            busfactory_rigyard_admission::Error::Invalid(m) => Self::new(USAGE, m),
            other => Self::new(STATE, other.to_string()),
        }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Self::new(STATE, e.to_string())
    }
}

impl From<serde_json::Error> for Fail {
    fn from(e: serde_json::Error) -> Self {
        Self::new(STATE, e.to_string())
    }
}
