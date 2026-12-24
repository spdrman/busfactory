use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use busfactory_depot_core::api::{
    ArtifactList, CancelResponse, ImagesResponse, ListPage, ListQuery, LogPage, PoolStatus, QueueResponse, RetryResponse,
    StageResponse, SubmitResponse, WaitManyResponse, WaitResponse, WorkersResponse,
};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::snapshot::LuggageManifest;
use busfactory_depot_core::{DepotError, JobId, JobRequest, JobStatus};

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
    async fn submit(&self, request: &JobRequest) -> Result<SubmitResponse, DepotError> {
        through!(self, submit(request))
    }
    async fn status(&self, job: JobId) -> Result<JobStatus, DepotError> {
        through!(self, status(job))
    }
    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        through!(self, list(query))
    }
    async fn wait(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        through!(self, wait(job, timeout_ms))
    }
    async fn wait_change(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        through!(self, wait_change(job, timeout_ms))
    }
    async fn wait_many(
        &self,
        jobs: &[JobId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        through!(self, wait_many(jobs, all, timeout_ms))
    }
    async fn logs(&self, job: JobId, cursor: u64, max_bytes: u32) -> Result<LogPage, DepotError> {
        through!(self, logs(job, cursor, max_bytes))
    }
    async fn cancel(&self, job: JobId) -> Result<CancelResponse, DepotError> {
        through!(self, cancel(job))
    }
    async fn force_cancel(&self, job: JobId) -> Result<CancelResponse, DepotError> {
        through!(self, force_cancel(job))
    }
    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        through!(self, images())
    }
    async fn retry(
        &self,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        through!(self, retry(job, acknowledge_unknown))
    }
    async fn workers(&self) -> Result<WorkersResponse, DepotError> {
        through!(self, workers())
    }
    async fn pool_status(&self) -> Result<PoolStatus, DepotError> {
        through!(self, pool_status())
    }
    async fn reservations(
        &self,
        days: u32,
    ) -> Result<busfactory_depot_core::reservations::ReservationReport, DepotError> {
        through!(self, reservations(days))
    }
    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        through!(self, queue())
    }
    async fn cache_status(&self) -> Result<busfactory_depot_core::api::CacheStatus, DepotError> {
        through!(self, cache_status())
    }
    async fn cache_drop(
        &self,
        drop: &busfactory_depot_core::api::CacheDrop,
    ) -> Result<busfactory_depot_core::api::CacheDropped, DepotError> {
        through!(self, cache_drop(drop))
    }
    async fn artifacts(&self, job: JobId) -> Result<ArtifactList, DepotError> {
        through!(self, artifacts(job))
    }
    async fn fetch_artifact(
        &self,
        job: JobId,
        artifact: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError> {
        through!(self, fetch_artifact(job, artifact, out))
    }
}
