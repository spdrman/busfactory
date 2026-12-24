use busfactory_devq_core::config::Role;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RoleLeaseChange {
    pub role: Role,
    pub why: String,
    pub for_seconds: u64,
}
