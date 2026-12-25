use std::sync::Arc;

use async_trait::async_trait;
use busfactory_depot_core::DepotError;
use serde_json::{Map, Value};

use crate::Server;

#[async_trait]
pub trait DepotAdmin: Send + Sync {
    async fn run(&self, tool: &str, args: &Map<String, Value>) -> Result<Value, DepotError>;
}

impl Server {
    pub fn with_depot_admin(mut self, admin: Arc<dyn DepotAdmin>) -> Self {
        self.admin = Some(admin);
        self
    }
}
