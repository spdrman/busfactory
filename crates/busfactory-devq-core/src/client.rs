//! The one way the CLI, the MCP tools and the screen reach a pool, so all three see the same
//! state and obey the same rules.

use std::io::Write;
use std::path::Path;

use async_trait::async_trait;

use crate::api::{
    ArtifactList, CancelResponse, ListPage, ListQuery, LogPage, RetryResponse, StageResponse,
    SubmitResponse, WaitManyResponse, WaitResponse, WorkersResponse,
};
use crate::error::DevqError;
use crate::id::JobId;
use crate::job::JobStatus;
use crate::request::JobRequest;
use crate::snapshot::SnapshotManifest;

#[async_trait]
pub trait DevqClient: Send + Sync {
    /// Uploads a packed snapshot. Do this before `submit`; a failed upload leaves no job.
    async fn stage(
        &self,
        manifest: &SnapshotManifest,
        archive: &Path,
    ) -> Result<StageResponse, DevqError>;

    async fn submit(&self, request: &JobRequest) -> Result<SubmitResponse, DevqError>;

    async fn status(&self, job: JobId) -> Result<JobStatus, DevqError>;

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DevqError>;

    /// Blocks for at most `timeout_ms` (capped at [`crate::api::MAX_WAIT_MS`]). Giving up, or
    /// dropping the future, never cancels the job.
    async fn wait(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DevqError>;

    /// Like [`DevqClient::wait`], and it also returns, unsettled, when the job's state or output
    /// changes, so a follower holds one request instead of asking again every half second.
    async fn wait_change(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DevqError>;

    /// One request for several jobs: `all` waits until every job has settled, otherwise until one has.
    /// At most [`crate::api::MAX_WAIT_JOBS`] jobs.
    async fn wait_many(
        &self,
        jobs: &[JobId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DevqError>;

    /// Output of the latest attempt after `cursor`.
    async fn logs(&self, job: JobId, cursor: u64, max_bytes: u32) -> Result<LogPage, DevqError>;

    async fn cancel(&self, job: JobId) -> Result<CancelResponse, DevqError>;

    async fn retry(
        &self,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DevqError>;

    async fn workers(&self) -> Result<WorkersResponse, DevqError>;

    async fn artifacts(&self, job: JobId) -> Result<ArtifactList, DevqError>;

    /// Streams one artifact into `out`. The caller checks the digest and owns the destination.
    async fn fetch_artifact(
        &self,
        job: JobId,
        artifact: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DevqError>;
}
