use std::path::{Path, PathBuf};
use std::process::Child;

use busfactory_rigyard_admission::model::{Admitted, Tick};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_trust::redact::Redactor;
use uuid::Uuid;

use crate::lifecycle::State;
use crate::store::{Error as StoreError, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    RigUnknown,
    RigDisabled,
    RigHosted,
    RigNotReserved,
    ReservationMissing,
    FallbackAllowed,
    NotTrusted,
    TtyRequired,
    PortForward,
    Snapshot,
    SecretEnv,
    SecretCommand,
    ReservedEnv,
    CwdEscapes,
    EmptyCommand,
    BinaryMissing,
    PinMismatch,
    VersionMismatch,
    RigMismatch,
}

impl Unsupported {
    pub const ALL: [Self; 19] = [
        Self::RigUnknown,
        Self::RigDisabled,
        Self::RigHosted,
        Self::RigNotReserved,
        Self::ReservationMissing,
        Self::FallbackAllowed,
        Self::NotTrusted,
        Self::TtyRequired,
        Self::PortForward,
        Self::Snapshot,
        Self::SecretEnv,
        Self::SecretCommand,
        Self::ReservedEnv,
        Self::CwdEscapes,
        Self::EmptyCommand,
        Self::BinaryMissing,
        Self::PinMismatch,
        Self::VersionMismatch,
        Self::RigMismatch,
    ];

    pub fn name(self) -> &'static str {
        todo!()
    }

    pub fn reason(self) -> &'static str {
        todo!()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub sha256: String,
}

impl Pin {
    pub fn verify(&self, binary: &Path) -> Result<(), Unsupported> {
        todo!()
    }
}

pub fn clean_env() -> Vec<(String, String)> {
    todo!()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RigEntry {
    pub name: String,
    pub enabled: bool,
    pub hosted: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("ledger: {0}")]
    Ledger(#[from] busfactory_rigyard_admission::Error),
    #[error("journal: {0}")]
    Journal(#[from] busfactory_rigyard_journal::Error),
    #[error("not dispatched, {}: {}", .0.name(), .0.reason())]
    Unsupported(Unsupported),
    #[error("os: {0}")]
    Os(String),
    #[error("no job {0}")]
    NoJob(Uuid),
}

pub struct Dispatched {
    pub state: State,
    pub child: Option<Child>,
}

pub struct Adapter {
    pub store: Store,
    pub store_dir: PathBuf,
    pub wrapper: PathBuf,
    pub offrig: PathBuf,
    pub pin: Pin,
    pub rigs: Vec<RigEntry>,
    pub work: PathBuf,
}

impl Adapter {
    pub fn dispatch(
        &mut self,
        ledger: &Ledger,
        redactor: &Redactor,
        admitted: &Admitted,
        attempt_id: Uuid,
        root: &Path,
    ) -> Result<Dispatched, Error> {
        todo!()
    }

    pub fn release_when_clear(
        &self,
        ledger: &mut Ledger,
        attempt_id: Uuid,
        tick: Tick,
    ) -> Result<bool, Error> {
        todo!()
    }
}
