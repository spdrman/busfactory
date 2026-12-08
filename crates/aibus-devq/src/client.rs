//! [`DevqClient`] over the coordinator's HTTP API.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use aibus_devq_core::api::{
    ArtifactList, CancelResponse, ListPage, ListQuery, LogPage, RetryRequest, RetryResponse,
    StageResponse, SubmitResponse, WaitResponse, WorkersResponse, MAX_WAIT_MS,
};
use aibus_devq_core::client::DevqClient;
use aibus_devq_core::config::DevqConfig;
use aibus_devq_core::snapshot::SnapshotManifest;
use aibus_devq_core::{DevqError, ErrorCode, JobId, JobRequest, JobStatus};
use async_trait::async_trait;
use reqwest::{header, Method, RequestBuilder, Response, Url};
use serde::de::DeserializeOwned;
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

pub struct HttpClient {
    http: reqwest::Client,
    base: Url,
    token: String,
}

fn invalid(message: String) -> DevqError {
    DevqError::new(ErrorCode::InvalidConfig, message)
}

fn unreachable(e: reqwest::Error) -> DevqError {
    DevqError::new(
        ErrorCode::CoordinatorUnavailable,
        format!("cannot reach the coordinator: {e}"),
    )
}

impl HttpClient {
    /// From the `[client]` table: the URL, the token's file and an optional CA of its own.
    pub fn connect(config: &DevqConfig) -> Result<Self, DevqError> {
        let client = &config.client;
        let base = Url::parse(&client.url)
            .map_err(|e| invalid(format!("client.url {:?}: {e}", client.url)))?;
        let loopback = matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if base.scheme() != "https" && !(base.scheme() == "http" && loopback) {
            return Err(invalid(format!(
                "client.url {base} would send the token in the clear; use https"
            )));
        }
        let path = client.token_file.as_ref().ok_or_else(|| {
            invalid("client.token_file is not set; it names the file holding your token".into())
        })?;
        let token = std::fs::read_to_string(path)
            .map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?
            .trim()
            .to_string();
        let mut http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(ca) = &client.ca_file {
            let pem = std::fs::read(ca)
                .map_err(|e| invalid(format!("cannot read {}: {e}", ca.display())))?;
            let ca_error = |e: reqwest::Error| invalid(format!("{}: {e}", ca.display()));
            http =
                http.add_root_certificate(reqwest::Certificate::from_pem(&pem).map_err(ca_error)?);
        }
        let http = http
            .build()
            .map_err(|e| invalid(format!("HTTP client: {e}")))?;
        Ok(Self { http, base, token })
    }

    /// `/v1/<segments>`, each segment encoded.
    fn call(&self, method: Method, segments: &[&str]) -> RequestBuilder {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().push("v1").extend(segments);
        }
        self.http.request(method, url).bearer_auth(&self.token)
    }

    /// Sends, and turns a refusal back into the coordinator's [`DevqError`].
    async fn send(request: RequestBuilder) -> Result<Response, DevqError> {
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.bytes().await.map_err(unreachable)?;
        Err(serde_json::from_slice(&body).unwrap_or_else(|_| {
            DevqError::new(
                ErrorCode::CoordinatorUnavailable,
                format!("the coordinator answered {status}"),
            )
        }))
    }

    async fn json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, DevqError> {
        let body = Self::send(request)
            .await?
            .bytes()
            .await
            .map_err(unreachable)?;
        serde_json::from_slice(&body).map_err(|e| {
            DevqError::new(
                ErrorCode::Internal,
                format!("the coordinator's answer does not parse: {e}"),
            )
        })
    }
}

#[async_trait]
impl DevqClient for HttpClient {
    async fn stage(
        &self,
        manifest: &SnapshotManifest,
        archive: &Path,
    ) -> Result<StageResponse, DevqError> {
        let digest = manifest.digest();
        let json = serde_json::to_vec(manifest)
            .map_err(|e| DevqError::new(ErrorCode::Internal, format!("manifest: {e}")))?;
        let io = |e: std::io::Error| {
            DevqError::new(
                ErrorCode::SnapshotInvalid,
                format!("cannot read {}: {e}", archive.display()),
            )
        };
        let file = tokio::fs::File::open(archive).await.map_err(io)?;
        let size = file.metadata().await.map_err(io)?.len();
        let mut head = (json.len() as u64).to_be_bytes().to_vec();
        head.extend(json);
        let length = head.len() as u64 + size;
        let body =
            reqwest::Body::wrap_stream(ReaderStream::new(std::io::Cursor::new(head).chain(file)));
        let request = self
            .call(Method::PUT, &["snapshots", &digest])
            .header(header::CONTENT_LENGTH, length)
            .body(body);
        Self::json(request).await
    }

    async fn submit(&self, request: &JobRequest) -> Result<SubmitResponse, DevqError> {
        let body = serde_json::to_vec(request)
            .map_err(|e| DevqError::new(ErrorCode::Internal, format!("request: {e}")))?;
        Self::json(self.call(Method::POST, &["jobs"]).body(body)).await
    }

    async fn status(&self, job: JobId) -> Result<JobStatus, DevqError> {
        Self::json(self.call(Method::GET, &["jobs", &job.to_string()])).await
    }

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DevqError> {
        let pairs: Vec<(&str, String)> = [
            ("state", query.state.map(|s| s.as_str().to_string())),
            ("project", query.project.clone()),
            ("agent", query.agent.clone()),
            ("cursor", query.cursor.map(|c| c.to_string())),
            ("limit", query.limit.map(|l| l.to_string())),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect();
        Self::json(self.call(Method::GET, &["jobs"]).query(&pairs)).await
    }

    async fn wait(&self, job: JobId, timeout_ms: u64) -> Result<WaitResponse, DevqError> {
        let timeout_ms = timeout_ms.min(MAX_WAIT_MS);
        let request = self
            .call(Method::GET, &["jobs", &job.to_string(), "wait"])
            .query(&[("timeout_ms", timeout_ms)])
            .timeout(Duration::from_millis(timeout_ms) + Duration::from_secs(15));
        Self::json(request).await
    }

    async fn logs(&self, job: JobId, cursor: u64, max_bytes: u32) -> Result<LogPage, DevqError> {
        let request = self
            .call(Method::GET, &["jobs", &job.to_string(), "logs"])
            .query(&[("cursor", cursor), ("max_bytes", u64::from(max_bytes))]);
        Self::json(request).await
    }

    async fn cancel(&self, job: JobId) -> Result<CancelResponse, DevqError> {
        Self::json(self.call(Method::POST, &["jobs", &job.to_string(), "cancel"])).await
    }

    async fn retry(
        &self,
        job: JobId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DevqError> {
        let body = serde_json::to_vec(&RetryRequest {
            acknowledge_unknown,
        })
        .map_err(|e| DevqError::new(ErrorCode::Internal, format!("request: {e}")))?;
        Self::json(
            self.call(Method::POST, &["jobs", &job.to_string(), "retry"])
                .body(body),
        )
        .await
    }

    async fn workers(&self) -> Result<WorkersResponse, DevqError> {
        Self::json(self.call(Method::GET, &["workers"])).await
    }

    async fn artifacts(&self, job: JobId) -> Result<ArtifactList, DevqError> {
        Self::json(self.call(Method::GET, &["jobs", &job.to_string(), "artifacts"])).await
    }

    async fn fetch_artifact(
        &self,
        job: JobId,
        artifact: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DevqError> {
        let request = self.call(
            Method::GET,
            &["jobs", &job.to_string(), "artifacts", artifact],
        );
        let mut response = Self::send(request).await?;
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            out.write_all(&chunk).map_err(|e| {
                DevqError::new(ErrorCode::Internal, format!("writing the artifact: {e}"))
            })?;
        }
        Ok(())
    }
}
