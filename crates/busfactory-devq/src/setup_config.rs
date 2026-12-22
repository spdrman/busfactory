use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::error::DevqError;
use busfactory_devq_core::probe::{HostReport, HostShell};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
pub struct SetupSettings {
    pub address: String,
    pub coordinator_image: String,
    pub build_root: String,
    pub registry_image: String,
    pub scratch: String,
    pub helper_image: String,
    pub queue: Option<String>,
}

impl SetupSettings {
    pub fn parse(_text: &str) -> Result<Self, String> {
        Err("not built".into())
    }

    pub fn beside(config: &Path) -> PathBuf {
        config.to_path_buf()
    }
}

pub type Connect = Arc<dyn Fn(&DevqConfig) -> Result<Arc<dyn DevqClient>, DevqError> + Send + Sync>;

pub struct ConfiguredSetup;

impl ConfiguredSetup {
    pub fn from_files(_devq_path: &Path, _devq: DevqConfig, _shell: Arc<dyn HostShell>, _connect: Connect) -> Result<Self, String> {
        Err("not built".into())
    }
}

#[async_trait::async_trait]
impl busfactory_mcp::Setup for ConfiguredSetup {
    fn plan(&self, _reports: &[HostReport]) -> Value {
        json!({ "ready": false })
    }

    async fn apply(&self, _reports: &[HostReport]) -> Value {
        json!({ "applied": false })
    }

    async fn verify(&self) -> Value {
        json!({ "ok": false })
    }
}
