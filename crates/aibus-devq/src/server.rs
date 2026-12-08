//! The `/v1` HTTP API over a [`Coordinator`]. Every request needs a bearer token; off loopback
//! the listener speaks TLS only (the configuration refuses anything else).

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use aibus_devq_core::api::{
    ArtifactList, ListQuery, RetryRequest, MAX_LOG_PAGE_BYTES, MAX_WAIT_MS,
};
use aibus_devq_core::config::DevqConfig;
use aibus_devq_core::resources::parse_bytes;
use aibus_devq_core::snapshot::{is_digest, SnapshotManifest};
use aibus_devq_core::{AttemptId, DevqError, ErrorCode, JobId, JobRequest};
use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;

use crate::auth::Tokens;
use crate::coordinator::Coordinator;

/// The largest JSON request body.
const MAX_JSON_BYTES: usize = 1024 * 1024;
/// The largest manifest ahead of a snapshot's archive.
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 256;
/// A peer that sends nothing for this long is dropped.
const IDLE: Duration = Duration::from_secs(60);

struct Api {
    coordinator: Arc<Coordinator>,
    tokens: Tokens,
    staging: Semaphore,
}

/// The TLS side of the listener, when the configuration names a certificate.
pub fn tls(config: &DevqConfig) -> Result<Option<TlsAcceptor>, DevqError> {
    let (Some(cert), Some(key)) = (&config.server.tls_cert, &config.server.tls_key) else {
        return Ok(None);
    };
    let bad = |e: String| DevqError::new(ErrorCode::InvalidConfig, format!("TLS: {e}"));
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|e| bad(format!("{}: {e}", cert.display())))?;
    let key =
        PrivateKeyDer::from_pem_file(key).map_err(|e| bad(format!("{}: {e}", key.display())))?;
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| bad(e.to_string()))?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|e| bad(e.to_string()))?;
    Ok(Some(TlsAcceptor::from(Arc::new(server))))
}

/// Answers requests on `listener` until `stop` completes. Reconciliation is [`Coordinator::run`]'s.
pub async fn serve(
    coordinator: Arc<Coordinator>,
    tokens: Tokens,
    listener: TcpListener,
    stop: impl Future<Output = ()>,
) -> Result<(), DevqError> {
    let acceptor = tls(coordinator.config())?;
    let staging = Semaphore::new(coordinator.config().limits.max_concurrent_staging as usize);
    let api = Arc::new(Api {
        coordinator,
        tokens,
        staging,
    });
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    loop {
        while tasks.try_join_next().is_some() {}
        let accept = async {
            let permit = connections.clone().acquire_owned().await;
            (permit, listener.accept().await)
        };
        let (permit, accepted) = tokio::select! {
            () = &mut stop => return Ok(()),
            a = accept => a,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let api = api.clone();
        let acceptor = acceptor.clone();
        tasks.spawn(async move {
            let _permit = permit;
            match acceptor {
                None => connection(api, stream).await,
                Some(acceptor) => match tokio::time::timeout(IDLE, acceptor.accept(stream)).await {
                    Ok(Ok(stream)) => connection(api, stream).await,
                    _ => tracing::debug!("TLS handshake failed"),
                },
            }
        });
    }
}

async fn connection(api: Arc<Api>, stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) {
    let service = service_fn(move |request| {
        let api = api.clone();
        async move { Ok::<_, Infallible>(api.respond(request).await) }
    });
    let served = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(IDLE)
        .serve_connection(TokioIo::new(stream), service)
        .await;
    if let Err(e) = served {
        tracing::debug!(error = %e, "connection ended");
    }
}

type Reply = Response<Full<Bytes>>;

fn json(status: StatusCode, body: &impl Serialize) -> Reply {
    let mut response = Response::new(Full::new(Bytes::from(
        serde_json::to_vec(body).unwrap_or_default(),
    )));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

fn ok(body: &impl Serialize) -> Result<Reply, DevqError> {
    Ok(json(StatusCode::OK, body))
}

fn status_of(code: ErrorCode) -> StatusCode {
    use ErrorCode as E;
    match code {
        E::Unauthenticated => StatusCode::UNAUTHORIZED,
        E::PermissionDenied => StatusCode::FORBIDDEN,
        E::NotFound => StatusCode::NOT_FOUND,
        E::IdempotencyConflict | E::InvalidState | E::RetryNeedsAcknowledge => StatusCode::CONFLICT,
        E::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,
        E::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        E::CoordinatorUnavailable | E::ManagerUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        E::NotImplemented => StatusCode::NOT_IMPLEMENTED,
        E::Internal | E::BackendError => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn bad(message: impl Into<String>) -> DevqError {
    DevqError::new(ErrorCode::InvalidArgument, message)
}

async fn read_json<T: serde::de::DeserializeOwned>(body: Incoming) -> Result<T, DevqError> {
    let bytes = tokio::time::timeout(IDLE, Limited::new(body, MAX_JSON_BYTES).collect())
        .await
        .map_err(|_| bad("the request body took too long"))?
        .map_err(|_| {
            DevqError::new(
                ErrorCode::PayloadTooLarge,
                format!("the request body is over {MAX_JSON_BYTES} bytes or broke off"),
            )
        })?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(|e| bad(format!("request body: {e}")))
}

impl Api {
    async fn respond(&self, request: Request<Incoming>) -> Reply {
        let method = request.method().clone();
        let path = request.uri().path().to_string();
        match self.route(request).await {
            Ok(reply) => reply,
            Err(mut error) => {
                let correlation = AttemptId::new().to_string();
                tracing::info!(%method, %path, code = %error.code.as_str(), %correlation, "request refused");
                error.correlation_id = Some(correlation);
                json(status_of(error.code), &error)
            }
        }
    }

    async fn route(&self, request: Request<Incoming>) -> Result<Reply, DevqError> {
        let authorization = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let who = self.tokens.check(authorization)?;
        let method = request.method().clone();
        let path = request.uri().path().to_string();
        // Only for its query decoding.
        let url = reqwest::Url::parse(&format!(
            "http://devq/?{}",
            request.uri().query().unwrap_or("")
        ))
        .map_err(|_| bad("the query string does not parse"))?;
        let query = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        let number = |name: &str| {
            query(name)
                .map(|v| {
                    v.parse::<u64>()
                        .map_err(|_| bad(format!("{name} must be a number")))
                })
                .transpose()
        };
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let job = |id: &str| id.parse::<JobId>();
        let c = &self.coordinator;
        match (&method, segments.as_slice()) {
            (&Method::GET, ["v1", "health"]) => ok(&c.health()),
            (&Method::GET, ["v1", "workers"]) => ok(&c.workers().await),
            (&Method::HEAD, ["v1", "snapshots", digest]) => {
                let found = is_digest(digest) && c.has_snapshot(digest)?;
                let mut reply = Response::new(Full::new(Bytes::new()));
                *reply.status_mut() = if found {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                };
                Ok(reply)
            }
            (&Method::PUT, ["v1", "snapshots", digest]) => {
                self.upload(digest, request.into_body()).await
            }
            (&Method::POST, ["v1", "jobs"]) => {
                let body: JobRequest = read_json(request.into_body()).await?;
                ok(&c.submit(&who, &body)?)
            }
            (&Method::GET, ["v1", "jobs"]) => {
                let list = ListQuery {
                    state: query("state").map(|s| s.parse()).transpose()?,
                    project: query("project"),
                    agent: query("agent"),
                    cursor: query("cursor").map(|s| s.parse()).transpose()?,
                    limit: number("limit")?.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                };
                ok(&c.list(&who, &list)?)
            }
            (&Method::GET, ["v1", "jobs", id]) => ok(&c.status(&who, job(id)?)?),
            (&Method::GET, ["v1", "jobs", id, "wait"]) => {
                let timeout = number("timeout_ms")?.unwrap_or(MAX_WAIT_MS);
                ok(&c.wait(&who, job(id)?, timeout).await?)
            }
            (&Method::GET, ["v1", "jobs", id, "logs"]) => {
                let cursor = number("cursor")?.unwrap_or(0);
                let max = number("max_bytes")?
                    .map_or(MAX_LOG_PAGE_BYTES, |n| u32::try_from(n).unwrap_or(u32::MAX));
                ok(&c.logs(&who, job(id)?, cursor, max).await?)
            }
            (&Method::POST, ["v1", "jobs", id, "cancel"]) => ok(&c.cancel(&who, job(id)?)?),
            (&Method::POST, ["v1", "jobs", id, "retry"]) => {
                let id = job(id)?;
                let body: RetryRequest = read_json(request.into_body()).await?;
                ok(&c.retry(&who, id, body.acknowledge_unknown)?)
            }
            // Nothing produces artifacts until #417; the ownership check is already the real one.
            (&Method::GET, ["v1", "jobs", id, "artifacts"]) => {
                c.status(&who, job(id)?)?;
                ok(&ArtifactList {
                    artifacts: Vec::new(),
                })
            }
            (&Method::GET, ["v1", "jobs", id, "artifacts", artifact]) => {
                c.status(&who, job(id)?)?;
                Err(DevqError::new(
                    ErrorCode::NotFound,
                    format!("job {id} has no artifact {artifact:?}"),
                ))
            }
            _ => Err(DevqError::new(
                ErrorCode::NotFound,
                format!("no such endpoint: {method} {path}"),
            )),
        }
    }

    /// `PUT /v1/snapshots/{digest}`: eight bytes of manifest length (big endian), the manifest's
    /// JSON, then the archive. Limits apply while the bytes arrive, not after.
    async fn upload(&self, digest: &str, mut body: Incoming) -> Result<Reply, DevqError> {
        if !is_digest(digest) {
            return Err(DevqError::new(
                ErrorCode::SnapshotInvalid,
                "the path must name a sha256 digest",
            ));
        }
        let _slot = self.staging.try_acquire().map_err(|_| {
            DevqError::new(
                ErrorCode::QuotaExceeded,
                "too many uploads at once; try again shortly",
            )
        })?;
        let limit = parse_bytes(&self.coordinator.config().limits.max_snapshot)?;
        let temp = TempFile(
            self.coordinator
                .staging_dir()
                .join(AttemptId::new().to_string()),
        );
        let io = |e: std::io::Error| {
            DevqError::new(ErrorCode::Internal, format!("storing the upload: {e}"))
        };
        let mut file = tokio::fs::File::create(&temp.0).await.map_err(io)?;
        let mut head = Vec::new();
        let mut manifest: Option<SnapshotManifest> = None;
        let mut stored = 0u64;
        loop {
            let frame = tokio::time::timeout(IDLE, body.frame())
                .await
                .map_err(|_| bad("the upload stalled"))?;
            let Some(frame) = frame else { break };
            let Ok(mut data) = frame
                .map_err(|e| bad(format!("the upload broke off: {e}")))?
                .into_data()
            else {
                continue;
            };
            if manifest.is_none() {
                head.extend_from_slice(&data);
                let Some(length) = head.first_chunk::<8>() else {
                    continue;
                };
                let length = usize::try_from(u64::from_be_bytes(*length)).unwrap_or(usize::MAX);
                if length > MAX_MANIFEST_BYTES {
                    return Err(DevqError::new(
                        ErrorCode::PayloadTooLarge,
                        "the manifest is too large",
                    ));
                }
                let Some(json) = head.get(8..8 + length) else {
                    continue;
                };
                manifest = Some(serde_json::from_slice(json).map_err(|e| {
                    DevqError::new(ErrorCode::SnapshotInvalid, format!("manifest: {e}"))
                })?);
                data = Bytes::from(head.split_off(8 + length));
            }
            stored += data.len() as u64;
            if stored > limit {
                return Err(DevqError::new(
                    ErrorCode::PayloadTooLarge,
                    format!("the snapshot is over limits.max_snapshot ({limit} bytes)"),
                ));
            }
            file.write_all(&data).await.map_err(io)?;
        }
        let manifest = manifest.ok_or_else(|| {
            DevqError::new(
                ErrorCode::SnapshotInvalid,
                "the upload ended inside the manifest",
            )
        })?;
        file.sync_all().await.map_err(io)?;
        let (coordinator, digest) = (self.coordinator.clone(), digest.to_string());
        // `temp` goes along, so a client that hangs up cannot delete the file under the check.
        let staged = tokio::task::spawn_blocking(move || {
            coordinator.stage(&digest, &manifest, &temp.0, stored)
        })
        .await
        .map_err(|e| DevqError::new(ErrorCode::Internal, format!("checking the upload: {e}")))?;
        ok(&staged?)
    }
}

/// An upload that did not become a snapshot leaves nothing behind.
struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        // Already renamed away when staging took it.
        let _ = std::fs::remove_file(&self.0);
    }
}
