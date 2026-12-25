use async_trait::async_trait;
use busfactory_depot_core::config::Role;
use busfactory_depot_core::DepotError;
use serde_json::Value;

#[async_trait]
pub trait Fleet: Send + Sync {
    async fn bus_standing(
        &self,
        name: &str,
        standing: &str,
        why: &str,
        now: bool,
    ) -> Result<Value, DepotError>;

    async fn bus_role(
        &self,
        name: &str,
        role: Role,
        why: &str,
        lease: Option<&str>,
    ) -> Result<Value, DepotError>;

    async fn guard_update(
        &self,
        bus: &str,
        image: Option<&str>,
        gpu: Option<(&str, u32)>,
    ) -> Result<Value, DepotError>;
}
