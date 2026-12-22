use std::path::PathBuf;

use async_trait::async_trait;
use busfactory_devq_core::defaults::PoolDefaults;
use busfactory_devq_core::error::DevqError;
use busfactory_devq_core::worker::Arch;

pub struct ClientSetup {
    pub url: String,
    pub token_file: PathBuf,
    pub ca_file: Option<PathBuf>,
}

pub struct Files {
    pub devq: PathBuf,
    pub busfactory: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub node: String,
    pub arch: Arch,
    pub ran: bool,
    pub detail: String,
}

#[derive(Debug)]
pub struct Failure {
    pub why: String,
    pub rows: Vec<Row>,
    pub rolled_back: bool,
}

#[async_trait]
pub trait Check: Send + Sync {
    async fn doctor(&self) -> Result<(), String>;
    async fn workers(&self) -> Result<Vec<(String, Arch)>, String>;
    async fn probe(&self, arch: Arch, key: &str) -> Result<String, String>;
}

pub fn client_config(_devq_config: &str, _setup: &ClientSetup) -> Result<String, DevqError> {
    Ok(String::new())
}

pub fn routes_config(_busfactory_config: &str, _defaults: &PoolDefaults) -> Result<String, DevqError> {
    Ok(String::new())
}

pub async fn apply(
    _files: &Files,
    _defaults: &PoolDefaults,
    _setup: &ClientSetup,
    _check: &dyn Check,
) -> Result<Vec<Row>, Failure> {
    Ok(Vec::new())
}
