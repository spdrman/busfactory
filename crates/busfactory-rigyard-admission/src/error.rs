use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("ledger: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("id: {0}")]
    Id(#[from] uuid::Error),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("not allowed in this state: {0}")]
    State(String),
    #[error("fenced: this handle adopted owner generation {adopted}, the ledger is at {current}")]
    Fenced { adopted: u64, current: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;
