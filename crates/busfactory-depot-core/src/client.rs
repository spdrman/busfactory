//! The one way the CLI, the MCP tools and the screen reach a fleet, so all three see the same
//! state and obey the same rules.

use std::io::Write;
use std::path::Path;

use async_trait::async_trait;

use crate::api::{
    BusesResponse, CancelResponse, FleetStatus, ImagesResponse, ListPage, ListQuery, LogPage,
    ParcelList, QueueResponse, RetryResponse, StageResponse, SubmitResponse, WaitManyResponse,
    WaitResponse,
};
use crate::error::DepotError;
use crate::id::TicketId;
use crate::luggage::LuggageManifest;
use crate::passenger::PassengerStatus;
use crate::request::PassengerRequest;

#[async_trait]
pub trait DepotClient: Send + Sync {
    /// Uploads a packed luggage. Do this before `submit`; a failed upload leaves no passenger.
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        archive: &Path,
    ) -> Result<StageResponse, DepotError>;

    async fn submit(&self, request: &PassengerRequest) -> Result<SubmitResponse, DepotError>;
    async fn submit_for_repo(
        &self,
        request: &PassengerRequest,
        _git_repo: Option<&str>,
    ) -> Result<SubmitResponse, DepotError> {
        self.submit(request).await
    }

    async fn status(&self, passenger: TicketId) -> Result<PassengerStatus, DepotError>;

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError>;

    /// Blocks for at most `timeout_ms` (capped at [`crate::api::MAX_WAIT_MS`]). Giving up, or
    /// dropping the future, never cancels the passenger.
    async fn wait(&self, passenger: TicketId, timeout_ms: u64) -> Result<WaitResponse, DepotError>;

    async fn wait_change(
        &self,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError>;

    async fn wait_many(
        &self,
        passengers: &[TicketId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError>;

    /// Output of the latest trip after `cursor`.
    async fn logs(
        &self,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError>;

    async fn cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError>;

    async fn force_cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError>;

    async fn retry(
        &self,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError>;

    async fn buses(&self) -> Result<BusesResponse, DepotError>;

    async fn queue(&self) -> Result<QueueResponse, DepotError>;

    async fn cache_status(&self) -> Result<crate::api::CacheStatus, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot list cache keys",
        ))
    }

    async fn cache_drop_plan(
        &self,
        _drop: &crate::api::CacheDrop,
    ) -> Result<crate::api::CacheDropped, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot plan a cache drop",
        ))
    }

    async fn cache_drop(
        &self,
        _drop: &crate::api::CacheDrop,
    ) -> Result<crate::api::CacheDropped, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot drop cache keys",
        ))
    }

    async fn images(&self) -> Result<ImagesResponse, DepotError>;

    async fn fleet_status(&self) -> Result<FleetStatus, DepotError>;

    async fn series(
        &self,
        _window: &str,
        _queue: Option<&str>,
    ) -> Result<crate::api::SeriesResponse, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot read the series",
        ))
    }

    async fn seat_reservations(
        &self,
        _days: u32,
    ) -> Result<crate::seat_reservations::SeatReservationReport, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot report seat_reservations",
        ))
    }

    async fn estimates(&self, _days: u32) -> Result<crate::estimates::EstimatesReport, DepotError> {
        Err(DepotError::new(
            crate::ErrorCode::NotImplemented,
            "this client cannot report estimates",
        ))
    }

    async fn parcels(&self, passenger: TicketId) -> Result<ParcelList, DepotError>;

    /// Streams one parcel into `out`. The caller checks the digest and owns the destination.
    async fn fetch_parcel(
        &self,
        passenger: TicketId,
        parcel: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError>;
}
