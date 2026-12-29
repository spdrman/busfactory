use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("journal: {0}")]
    Journal(#[from] busfactory_rigyard_journal::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("config: {0}")]
    Config(#[from] toml::de::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Refused(String),
}

pub type Result<T> = std::result::Result<T, Error>;
