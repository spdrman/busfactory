use std::path::PathBuf;

use async_trait::async_trait;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::{DepotError, ErrorCode};
use serde_json::Value;

pub struct FleetAdmin {
    config: DepotConfig,
    file: Option<PathBuf>,
}

impl FleetAdmin {
    pub fn new(config: DepotConfig, file: Option<PathBuf>) -> Self {
        Self { config, file }
    }
}

fn unfinished() -> DepotError {
    DepotError::new(ErrorCode::NotImplemented, "not built yet")
}

#[async_trait]
impl busfactory_mcp::Fleet for FleetAdmin {
    async fn bus_standing(
        &self,
        _name: &str,
        _standing: &str,
        _why: &str,
        _now: bool,
    ) -> Result<Value, DepotError> {
        let _ = (&self.config, &self.file);
        Err(unfinished())
    }

    async fn bus_role(
        &self,
        _name: &str,
        _role: Role,
        _why: &str,
        _lease: Option<&str>,
    ) -> Result<Value, DepotError> {
        Err(unfinished())
    }

    async fn guard_update(
        &self,
        _bus: &str,
        _image: Option<&str>,
        _gpu: Option<(&str, u32)>,
    ) -> Result<Value, DepotError> {
        Err(unfinished())
    }
}
