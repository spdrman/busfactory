use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_devq_core::api::{
    ArtifactList, CancelResponse, ListPage, ListQuery, LogPage, QueueResponse, RetryResponse,
    StageResponse, SubmitResponse, WaitResponse, WorkersResponse,
};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::snapshot::SnapshotManifest;
use busfactory_devq_core::{DevqError, JobId, JobRequest, JobStatus};

use crate::client::HttpClient;

pub struct ReloadingClient {
    flag: Option<PathBuf>,
    coordinator: Option<String>,
    current: Mutex<Option<std::sync::Arc<Result<HttpClient, DevqError>>>>,
}

impl ReloadingClient {
    pub fn new(flag: Option<&Path>, coordinator: Option<&str>) -> Self {
        Self {
            flag: flag.map(Path::to_path_buf),
            coordinator: coordinator.map(str::to_owned),
            current: Mutex::new(None),
        }
    }

    fn connect(&self) -> std::sync::Arc<Result<HttpClient, DevqError>> {
        let mut held = self.current.lock().unwrap_or_else(|e| e.into_inner());
        held.get_or_insert_with(|| {
            let config = DevqConfig::load(discover(self.flag.as_deref()).as_deref())
                .and_then(|config| match &self.coordinator {
                    Some(name) => config.select(name),
                    None => Ok(config),
                });
            std::sync::Arc::new(config.and_then(|config| HttpClient::connect(&config)))
        })
        .clone()
    }

    fn client(&self) -> Result<std::sync::Arc<Result<HttpClient, DevqError>>, DevqError> {
        Ok(self.connect())
    }
}

macro_rules! through {
    ($self:ident, $call:ident($($arg:expr),*)) => {{
        let held = $self.client()?;
        match held.as_ref() {
            Ok(client) => client.$call($($arg),*).await,
            Err(e) => Err(e.clone()),
        }
    }};
}

#[async_trait]
impl DevqClient for ReloadingClient {
    async fn stage(
        &self,
        manifest: &SnapshotManifest,
        archive: &Path,
    ) -> Result<StageResponse, DevqError> {
        through!(self, stage(manifest, archive))
    }
    async fn submit(&self, request: &JobRequest) -> Result<SubmitResponse, DevqError> {
        through!(self, submit(request))
    }
    async fn status(&self, job: JobId) -> Result<JobStatus, DevqError> {
        through!(self, status(job))
    }
    async fn list(&self, query: &ListQuery) -> Result<ListPage, DevqError> {
        through!(self, list(query))
    }
    async fn wait(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DevqError> {
        through!(self, wait(job, timeout_ms))
    }
    async fn logs(&self, job: JobId, cursor: u64, max_bytes: u32) -> Result<LogPage, DevqError> {
        through!(self, logs(job, cursor, max_bytes))
    }
    async fn cancel(&self, job: JobId) -> Result<CancelResponse, DevqError> {
        through!(self, cancel(job))
    }
    async fn retry(
        &self,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DevqError> {
        through!(self, retry(job, acknowledge_unknown))
    }
    async fn workers(&self) -> Result<WorkersResponse, DevqError> {
        through!(self, workers())
    }
    async fn queue(&self) -> Result<QueueResponse, DevqError> {
        through!(self, queue())
    }
    async fn artifacts(&self, job: JobId) -> Result<ArtifactList, DevqError> {
        through!(self, artifacts(job))
    }
    async fn fetch_artifact(
        &self,
        job: JobId,
        artifact: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DevqError> {
        through!(self, fetch_artifact(job, artifact, out))
    }
}
