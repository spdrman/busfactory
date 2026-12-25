use std::sync::Arc;

use busfactory_core::live::LiveCap;
use busfactory_core::Redactor;
use rmcp::model::{CallToolResult, JsonObject, ServerCapabilities, Tool};
use rmcp::ErrorData;
use serde_json::Value;

use crate::Server;

pub trait JourneyAsk: Send + Sync {
    fn ask(&self, ask: Value) -> Result<Value, String>;
}

pub struct JourneyServer {
    caps: Vec<LiveCap>,
}

impl JourneyServer {
    pub fn new(_link: Arc<dyn JourneyAsk>, caps: &[LiveCap], _redactor: Redactor) -> Self {
        Self {
            caps: caps.to_vec(),
        }
    }

    pub fn with_depot(self, _depot: Server) -> Self {
        self
    }

    pub fn capabilities(&self) -> ServerCapabilities {
        ServerCapabilities::builder().enable_resources().build()
    }

    pub fn tools(&self) -> Vec<Tool> {
        let _ = &self.caps;
        Vec::new()
    }

    pub fn call(&self, name: &str, _args: Option<JsonObject>) -> Result<CallToolResult, ErrorData> {
        Err(ErrorData::invalid_params(
            format!("not built: {name}"),
            None,
        ))
    }
}
