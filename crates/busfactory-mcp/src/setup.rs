use async_trait::async_trait;
use busfactory_devq_core::probe::HostReport;
use rmcp::model::Tool;
use serde_json::Value;

#[async_trait]
pub trait Setup: Send + Sync {
    fn plan(&self, reports: &[HostReport]) -> Value;
    async fn apply(&self, reports: &[HostReport]) -> Value;
    async fn verify(&self) -> Value;
}

pub(crate) fn tools() -> Vec<Tool> {
    Vec::new()
}
