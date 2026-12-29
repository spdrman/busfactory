use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Refusal {
    #[error("no valid credential")]
    Unauthenticated,
    #[error("the {0} is too short")]
    WeakSecret(&'static str),
    #[error("the grant was not issued by this coordinator")]
    SpoofedGrant,
    #[error("the grant was revoked")]
    RevokedGrant,
    #[error("the grant has expired")]
    ExpiredGrant,
    #[error("the grant does not cover this {0}")]
    NotCovered(&'static str),
    #[error("only an operator may {0}")]
    OperatorOnly(&'static str),
    #[error("the job names principal {claimed} but the caller is {actual}")]
    SpoofedIdentity { claimed: String, actual: String },
    #[error("rig {0} did not prove its identity")]
    WorkerUnproven(String),
    #[error("{0} is a denied location")]
    DeniedPath(String),
    #[error("{0} is required and cannot be transferred safely")]
    RequiredInputDenied(String),
    #[error("environment variable {0} is a credential and is not forwarded")]
    DeniedEnv(String),
    #[error("{place} holds a {kind}")]
    SecretFound { place: String, kind: &'static str },
    #[error("{0} is a symlink that leaves the workspace, or is reached through one")]
    SymlinkEscape(String),
    #[error("{0} is not a plain relative path")]
    BadPath(String),
    #[error("{0} is over the size limit")]
    TooLarge(String),
    #[error("no such job for this caller")]
    NoAccess,
    #[error("cache entry {0} failed its check and was set aside")]
    CacheTampered(String),
    #[error("lane {0} is already live")]
    LaneBusy(String),
    #[error("no free port block")]
    PortsExhausted,
    #[error("conflicting writes to {paths:?}, both versions kept in {preserved:?}")]
    Conflict {
        paths: Vec<String>,
        preserved: PathBuf,
    },
    #[error("another write-back is running for this workspace")]
    WriteBackBusy,
    #[error("io: {0}")]
    Io(String),
    #[error("journal: {0}")]
    Journal(String),
}

pub type Result<T> = std::result::Result<T, Refusal>;

impl From<std::io::Error> for Refusal {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<busfactory_rigyard_journal::Error> for Refusal {
    fn from(error: busfactory_rigyard_journal::Error) -> Self {
        Self::Journal(error.to_string())
    }
}
