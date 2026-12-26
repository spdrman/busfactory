//! One error type for the binary, with the exit code mapping from 06 section 3.

use std::path::PathBuf;

use busfactory_provider::{ConfigError, ProviderError};

use crate::ids::AccountName;
use crate::run::ShiftError;

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("no credential for account {0}")]
    Missing(AccountName),
    #[error("account {0} was rejected")]
    Rejected(AccountName),
    /// Also the TUI banner.
    #[error(
        "no account serves model {0}; add one with: busfactory account add <name> --provider <id>"
    )]
    NoAccountForModel(String),
    /// A `key_ref` that is not `keyring:`, `env:` or `file:`. The value is never echoed: it may
    /// be the secret itself.
    #[error("account {0}: key_ref is not a reference")]
    NotAReference(AccountName),
    #[error("no account named {0}")]
    UnknownAccount(AccountName),
    #[error("{}: mode {:04o} lets other users read the key; shift: chmod 600 {}", .0.display(), .1, .0.display())]
    FileMode(PathBuf, u32),
    #[error("{}: the key file is not owned by you", .0.display())]
    FileOwner(PathBuf),
    #[error("{}: {}", .0.display(), .1)]
    Unreadable(PathBuf, String),
    /// No keychain on this machine. `account add` offers `--env` and `--file` instead.
    #[error("no keychain available: {0}; use --env <VAR> or --file <PATH> instead, a key is never stored in plaintext")]
    NoKeychain(String),
    /// A refresh or login failed, or the stored tokens cannot be used. Surfaces as an auth error.
    #[error("oauth: {0}")]
    OAuth(String),
    #[error("keychain: {0}")]
    Keychain(String),
    /// A token source (`gcloud auth print-access-token`) gave no token. Never carries its output.
    #[error("access token: {0}")]
    Token(String),
    /// A shift's provider refused the credential; the text is the shift's banner.
    #[error("{0}")]
    ShiftRejected(String),
}

#[derive(Debug, thiserror::Error)]
pub enum BusfactoryError {
    #[error("usage: {0}")]
    Usage(String),
    #[error("config: {0}")]
    Config(#[from] ConfigError),
    /// The config or settings file is invalid; the message carries `path:line`.
    #[error("config: {0}")]
    ConfigFile(#[from] crate::config::ConfigFileError),
    /// `--driver <name>` or `@driver-<name>` names no definition.
    #[error("no driver named {0}; see: busfactory driver list")]
    UnknownDriver(String),
    #[error("auth: {0}")]
    Auth(#[from] CredentialError),
    #[error("provider: {0}")]
    Provider(#[from] ProviderError),
    #[error("denied: {0}")]
    Denied(String),
    #[error("interrupted")]
    Interrupted,
    #[error("budget exceeded: {0}")]
    Budget(String),
    #[error("a person is needed: {0}")]
    NeedsPerson(String),
    #[error("shift failed: {0}")]
    Run(#[from] ShiftError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl BusfactoryError {
    /// Process exit code (06 section 3). 11 and 12 belong to `doctor` and
    /// `driver validate`, which do not produce a `BusfactoryError`.
    pub fn exit_code(&self) -> u8 {
        match self {
            BusfactoryError::Io(_) => 1,
            BusfactoryError::Usage(_) => 2,
            BusfactoryError::Config(_)
            | BusfactoryError::ConfigFile(_)
            | BusfactoryError::UnknownDriver(_) => 3,
            BusfactoryError::Auth(_) => 4,
            BusfactoryError::Provider(_) => 5,
            BusfactoryError::Denied(_) => 6,
            BusfactoryError::Interrupted => 7,
            BusfactoryError::Budget(_) => 8,
            BusfactoryError::NeedsPerson(_) => 9,
            BusfactoryError::Run(_) => 10,
        }
    }
}
