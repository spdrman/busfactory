use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use busfactory_depot_core::api::{
    BusesResponse, CancelResponse, FleetStatus, ImagesResponse, ListPage, ListQuery, LogPage,
    ParcelList, QueueResponse, RetryResponse, StageResponse, SubmitResponse, WaitManyResponse,
    WaitResponse,
};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{DepotError, PassengerRequest, PassengerStatus, TicketId};

use crate::client::HttpClient;

type Stamp = Option<(SystemTime, u64)>;

struct Connected {
    config: Option<PathBuf>,
    watched: Vec<(PathBuf, Stamp)>,
    client: Arc<Result<HttpClient, DepotError>>,
}

pub struct ReloadingClient {
    flag: Option<PathBuf>,
    coordinator: Option<String>,
    current: Mutex<Option<Connected>>,
}

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl ReloadingClient {
    pub fn new(flag: Option<&Path>, coordinator: Option<&str>) -> Self {
        Self {
            flag: flag.map(Path::to_path_buf),
            coordinator: coordinator.map(str::to_owned),
            current: Mutex::new(None),
        }
    }

    fn client(&self) -> Arc<Result<HttpClient, DepotError>> {
        let config_path = discover(self.flag.as_deref());
        let mut held = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = held.as_ref() {
            let unchanged = c.config == config_path
                && c.watched.iter().all(|(path, seen)| stamp(path) == *seen);
            if unchanged {
                return c.client.clone();
            }
        }
        let mut watched: Vec<(PathBuf, Stamp)> =
            config_path.iter().map(|p| (p.clone(), stamp(p))).collect();
        let config =
            DepotConfig::load(config_path.as_deref()).and_then(|config| match &self.coordinator {
                Some(name) => config.select(name),
                None => Ok(config),
            });
        if let Ok(config) = &config {
            let files = [&config.client.token_file, &config.client.ca_file];
            watched.extend(files.into_iter().flatten().map(|p| (p.clone(), stamp(p))));
        }
        let client = Arc::new(config.and_then(|config| HttpClient::connect(&config)));
        *held = Some(Connected {
            config: config_path,
            watched,
            client: client.clone(),
        });
        client
    }
}

macro_rules! through {
    ($self:ident, $call:ident($($arg:expr),*)) => {{
        let held = $self.client();
        match held.as_ref() {
            Ok(client) => client.$call($($arg),*).await,
            Err(e) => Err(e.clone()),
        }
    }};
}

#[async_trait]
impl DepotClient for ReloadingClient {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        archive: &Path,
    ) -> Result<StageResponse, DepotError> {
        through!(self, stage(manifest, archive))
    }
    async fn submit(&self, request: &PassengerRequest) -> Result<SubmitResponse, DepotError> {
        through!(self, submit(request))
    }
    async fn submit_for_repo(
        &self,
        request: &PassengerRequest,
        git_repo: Option<&str>,
    ) -> Result<SubmitResponse, DepotError> {
        through!(self, submit_for_repo(request, git_repo))
    }
    async fn status(&self, passenger: TicketId) -> Result<PassengerStatus, DepotError> {
        through!(self, status(passenger))
    }
    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        through!(self, list(query))
    }
    async fn wait(&self, passenger: TicketId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        through!(self, wait(passenger, timeout_ms))
    }
    async fn wait_change(
        &self,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        through!(self, wait_change(passenger, timeout_ms))
    }
    async fn wait_many(
        &self,
        passengers: &[TicketId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        through!(self, wait_many(passengers, all, timeout_ms))
    }
    async fn logs(
        &self,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError> {
        through!(self, logs(passenger, cursor, max_bytes))
    }
    async fn cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        through!(self, cancel(passenger))
    }
    async fn force_cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        through!(self, force_cancel(passenger))
    }
    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        through!(self, images())
    }
    async fn retry(
        &self,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        through!(self, retry(passenger, acknowledge_unknown))
    }
    async fn buses(&self) -> Result<BusesResponse, DepotError> {
        through!(self, buses())
    }
    async fn fleet_status(&self) -> Result<FleetStatus, DepotError> {
        through!(self, fleet_status())
    }
    async fn series(
        &self,
        window: &str,
        queue: Option<&str>,
    ) -> Result<busfactory_depot_core::api::SeriesResponse, DepotError> {
        through!(self, series(window, queue))
    }
    async fn seat_reservations(
        &self,
        days: u32,
    ) -> Result<busfactory_depot_core::seat_reservations::SeatReservationReport, DepotError> {
        through!(self, seat_reservations(days))
    }
    async fn estimates(
        &self,
        days: u32,
    ) -> Result<busfactory_depot_core::estimates::EstimatesReport, DepotError> {
        through!(self, estimates(days))
    }
    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        through!(self, queue())
    }
    async fn cache_status(&self) -> Result<busfactory_depot_core::api::CacheStatus, DepotError> {
        through!(self, cache_status())
    }
    async fn cache_drop_plan(
        &self,
        drop: &busfactory_depot_core::api::CacheDrop,
    ) -> Result<busfactory_depot_core::api::CacheDropped, DepotError> {
        through!(self, cache_drop_plan(drop))
    }
    async fn cache_drop(
        &self,
        drop: &busfactory_depot_core::api::CacheDrop,
    ) -> Result<busfactory_depot_core::api::CacheDropped, DepotError> {
        through!(self, cache_drop(drop))
    }
    async fn parcels(&self, passenger: TicketId) -> Result<ParcelList, DepotError> {
        through!(self, parcels(passenger))
    }
    async fn fetch_parcel(
        &self,
        passenger: TicketId,
        parcel: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError> {
        through!(self, fetch_parcel(passenger, parcel, out))
    }
}
