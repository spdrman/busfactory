use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("journal: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("id: {0}")]
    Id(#[from] uuid::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid record: {0}")]
    Invalid(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("not allowed in this state: {0}")]
    State(String),
    #[error("schema version {found} is not readable, this build reads major {supported}")]
    UnsupportedSchema { found: String, supported: u32 },
}

pub type Result<T> = std::result::Result<T, Error>;
