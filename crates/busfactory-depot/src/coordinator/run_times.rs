use busfactory_depot_core::{DepotError, TicketId};

use super::Coordinator;

impl Coordinator {
    pub fn refresh_run_times(&self) -> Result<usize, DepotError> {
        Ok(0)
    }

    pub async fn wait_estimates(&self) -> Result<Vec<(TicketId, Option<u64>)>, DepotError> {
        Ok(Vec::new())
    }

    pub fn pin_expected_starts(&self) -> Vec<(TicketId, String, i64)> {
        Vec::new()
    }
}
