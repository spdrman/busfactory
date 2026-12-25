use std::collections::HashSet;
use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use busfactory_depot_core::api::{
    DiscoveryResponse, ImagesResponse, JobEvent, ListQuery, RetryRequest, MAX_LOG_PAGE_BYTES,
    MAX_WAIT_MS,
};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::error::RETRY_AFTER_SECONDS;
use busfactory_depot_core::report::{
    FinalReport, LogChunk, PROTOCOL_HEADER, PROTOCOL_VERSION, RUNNER_API,
};
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::snapshot::{is_digest, LuggageManifest};
use busfactory_depot_core::{
    AttemptId, DepotError, ErrorCode, JobId, JobRequest, JobStatus, LoadReport,
};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tokio_util::io::ReaderStream;

use crate::auth::{Principal, Tokens};
use crate::coordinator::{Coordinator, Told};

const MAX_JSON_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 256;
const MAX_RUNNER_JSON_BYTES: usize = 4 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(60);
const EVENTS_MAX: Duration = Duration::from_secs(600);

struct Api {
    coordinator: Arc<Coordinator>,
    tokens: Tokens,
    staging: Semaphore,
    uploads: Semaphore,
    uploading: Mutex<HashSet<AttemptId>>,
    stopping: AtomicBool,
}

pub fn tls(config: &DepotConfig) -> Result<Option<TlsAcceptor>, DepotError> {
    let (Some(cert), Some(key)) = (&config.server.tls_cert, &config.server.tls_key) else {
        return Ok(None);
    };
    let bad = |e: String| DepotError::new(ErrorCode::InvalidConfig, format!("TLS: {e}"));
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

pub async fn serve(
    coordinator: Arc<Coordinator>,
    tokens: Tokens,
    listener: TcpListener,
    stop: impl Future<Output = ()>,
) -> Result<(), DepotError> {
    let acceptor = tls(&coordinator.config())?;
    let staging = Semaphore::new(coordinator.config().limits.max_concurrent_staging as usize);
    let api = Arc::new(Api {
        coordinator,
        tokens,
        staging,
        uploads: Semaphore::new(8),
        uploading: Mutex::default(),
        stopping: AtomicBool::new(false),
    });
    const DRAIN: Duration = Duration::from_secs(5);
    let mut drain_ends = None;
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    loop {
        while tasks.try_join_next().is_some() {}
        let accept = async {
            let permit = connections.clone().acquire_owned().await;
            (permit, listener.accept().await)
        };
        let ends = drain_ends;
        let drained = async move {
            match ends {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        };
        let (permit, accepted) = tokio::select! {
            () = &mut stop, if drain_ends.is_none() => {
                api.stopping.store(true, Ordering::Relaxed);
                drain_ends = Some(tokio::time::Instant::now() + DRAIN);
                continue;
            }
            () = drained => return Ok(()),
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

type Reply = Response<UnsyncBoxBody<Bytes, std::io::Error>>;

fn bytes(body: impl Into<Bytes>) -> Reply {
    Response::new(
        Full::new(body.into())
            .map_err(|never| match never {})
            .boxed_unsync(),
    )
}

async fn stream(path: &std::path::Path) -> Result<Reply, DepotError> {
    let gone = |e: std::io::Error| {
        let code = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::NotFound,
            _ => ErrorCode::Internal,
        };
        DepotError::new(code, format!("that file cannot be read: {e}"))
    };
    let file = tokio::fs::File::open(path).await.map_err(gone)?;
    let length = file.metadata().await.map_err(gone)?.len();
    let body = StreamBody::new(ReaderStream::new(file).map(|c| c.map(Frame::data))).boxed_unsync();
    let mut response = Response::new(body);
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, length.into());
    Ok(response)
}

fn json(status: StatusCode, body: &impl Serialize) -> Reply {
    let mut response = bytes(serde_json::to_vec(body).unwrap_or_default());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

fn check_protocol(request: &Request<Incoming>) -> Result<(), DepotError> {
    let Some(value) = request.headers().get(PROTOCOL_HEADER) else {
        return Err(DepotError::new(
            ErrorCode::UnsupportedProtocol,
            format!("every request needs a {PROTOCOL_HEADER}: {PROTOCOL_VERSION} header, and this one has none"),
        ));
    };
    let version: u32 = value
        .to_str()
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| bad(format!("{PROTOCOL_HEADER} must be a number")))?;
    if version != PROTOCOL_VERSION {
        let side = if version < PROTOCOL_VERSION { "older" } else { "newer" };
        return Err(DepotError::new(
            ErrorCode::UnsupportedProtocol,
            format!("this coordinator speaks protocol {PROTOCOL_VERSION}, and the caller speaks {version}, which is {side}: update the caller"),
        ));
    }
    Ok(())
}

fn ok(body: &impl Serialize) -> Result<Reply, DepotError> {
    Ok(json(StatusCode::OK, body))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DepotError> + Send + 'static,
) -> Result<T, DepotError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| DepotError::new(ErrorCode::Internal, format!("journal task: {e}")))?
}

fn status_of(code: ErrorCode) -> StatusCode {
    use ErrorCode as E;
    match code {
        E::Unauthenticated => StatusCode::UNAUTHORIZED,
        E::PermissionDenied => StatusCode::FORBIDDEN,
        E::NotFound => StatusCode::NOT_FOUND,
        E::IdempotencyConflict
        | E::InvalidState
        | E::RetryNeedsAcknowledge
        | E::SnapshotExpired => StatusCode::CONFLICT,
        E::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,
        E::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        E::CoordinatorUnavailable | E::ManagerUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        E::NotImplemented => StatusCode::NOT_IMPLEMENTED,
        E::UnsupportedProtocol => StatusCode::UPGRADE_REQUIRED,
        E::Internal | E::BackendError => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn bad(message: impl Into<String>) -> DepotError {
    DepotError::new(ErrorCode::InvalidArgument, message)
}

async fn read_json<T: serde::de::DeserializeOwned>(
    body: Incoming,
    limit: usize,
) -> Result<T, DepotError> {
    let bytes = tokio::time::timeout(IDLE, Limited::new(body, limit).collect())
        .await
        .map_err(|_| bad("the request body took too long"))?
        .map_err(|_| {
            DepotError::new(
                ErrorCode::PayloadTooLarge,
                format!("the request body is over {limit} bytes or broke off"),
            )
        })?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(|e| bad(format!("request body: {e}")))
}

impl Api {
    async fn respond(&self, request: Request<Incoming>) -> Reply {
        let method = request.method().clone();
        let path = request.uri().path().to_string();
        let routed = if self.stopping.load(Ordering::Relaxed) {
            Err(DepotError::new(
                ErrorCode::CoordinatorUnavailable,
                "the coordinator is stopping",
            ))
        } else {
            match check_protocol(&request) {
                Ok(()) => self.route(request).await,
                Err(e) => Err(e),
            }
        };
        let mut reply = match routed {
            Ok(reply) => reply,
            Err(mut error) => {
                let correlation = AttemptId::new().to_string();
                let reason = error.message.replace(['\n', '\r'], " ");
                tracing::info!(%method, %path, code = %error.code.as_str(), %reason, %correlation, "request refused");
                error.correlation_id = Some(correlation);
                let mut reply = json(status_of(error.code), &error);
                let retry_after = match error.code {
                    ErrorCode::QuotaExceeded => Some(RETRY_AFTER_SECONDS),
                    _ if reply.status() == StatusCode::SERVICE_UNAVAILABLE => Some(5),
                    _ => None,
                };
                if let Some(seconds) = retry_after {
                    reply
                        .headers_mut()
                        .insert(header::RETRY_AFTER, seconds.into());
                }
                reply
            }
        };
        reply.headers_mut().insert(
            header::HeaderName::from_static(PROTOCOL_HEADER),
            header::HeaderValue::from(PROTOCOL_VERSION),
        );
        reply
    }

    async fn take_load(&self, node: &str, request: Request<Incoming>) -> Result<Reply, DepotError> {
        let report: LoadReport = read_json(request.into_body(), MAX_JSON_BYTES).await?;
        self.coordinator.report_load(node, report.load);
        if let Some(bytes) = report.mem_available_bytes {
            self.coordinator.report_memory_available(node, bytes);
        }
        if let Some(probe) = report.gpu {
            self.coordinator.report_gpu(node, probe);
        }
        if let Some(hardware) = report.hardware {
            self.coordinator.report_hardware(node, hardware);
        }
        if let Some(top) = report.io_top {
            self.coordinator.report_io_top(node, top);
        }
        ok(&serde_json::json!({ "sample_io": self.coordinator.sampling_io(node) }))
    }

    async fn route(&self, request: Request<Incoming>) -> Result<Reply, DepotError> {
        let authorization = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if let Some(rest) = request.uri().path().strip_prefix(RUNNER_API) {
            let rest = rest.to_string();
            return self.runner(&rest, authorization.as_deref(), request).await;
        }
        if request.method() == Method::GET && request.uri().path() == "/.well-known/depot" {
            let config = self.coordinator.config();
            return ok(&DiscoveryResponse {
                pool: config.pool.name.clone(),
                url: config.server.public_url.clone(),
            });
        }
        if request.method() == Method::POST && self.tokens.reports_load(authorization.as_deref()) {
            let path = request.uri().path().to_string();
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            return match segments.as_slice() {
                ["v1", "workers", node, "load"] => self.take_load(node, request).await,
                _ => Err(DepotError::new(
                    ErrorCode::PermissionDenied,
                    "this token only reports a node's load",
                )),
            };
        }
        let who = self.tokens.check(authorization.as_deref())?;
        let method = request.method().clone();
        let path = request.uri().path().to_string();
        let url = reqwest::Url::parse(&format!(
            "http://depot/?{}",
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
            (&Method::GET, ["v1", "images"]) => ok(&ImagesResponse {
                images: c.config().images.clone(),
            }),
            (&Method::GET, ["v1", "queue"]) => ok(&c.queue().await?),
            (&Method::POST, ["v1", "workers", node, "load"]) => {
                if !who.operator {
                    return Err(DepotError::new(
                        ErrorCode::PermissionDenied,
                        "only an operator token reports a node's load",
                    ));
                }
                self.take_load(node, request).await
            }
            (&Method::GET, ["v1", "cache"]) => ok(&c.cache_status(&who).await?),
            (&Method::POST, ["v1", "cache", "drop"]) => {
                let drop: busfactory_depot_core::api::CacheDrop = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                ok(&c.cache_drop(&who, &drop).await?)
            }
            (&Method::GET, ["v1", "roster"]) => ok(&c.roster()?),
            (&Method::POST, ["v1", "nodes", name]) => {
                let change: crate::roster::NodeChange = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.set_node(&who, name, &change).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::POST, ["v1", "nodes", name, "role"]) => {
                let change: crate::roster::RoleChange = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.set_role(&who, name, &change).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::POST, ["v1", "nodes", name, "role-lease"]) => {
                let lease: crate::role_lease::RoleLeaseChange = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.lease_role(&who, name, &lease).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::GET | &Method::POST, ["v1", "reload"]) => {
                if !who.operator {
                    return Err(DepotError::new(ErrorCode::PermissionDenied, "only an operator token reloads the coordinator's config"));
                }
                let reloaded = if method == Method::POST { c.reload(&who.name)? } else { c.pending_reload()? };
                ok(&crate::restart::ConfigChanges { changed: reloaded.changed, restart_needed: reloaded.restart_needed })
            }
            (&Method::GET, ["v1", "audit"]) => {
                if !who.operator {
                    return Err(DepotError::new(ErrorCode::PermissionDenied, "the audit is for operators"));
                }
                ok(&c.audit_since(number("since_ms")?.unwrap_or(0))?)
            }
            (&Method::POST, ["v1", "audit"]) => {
                let posted: crate::audit::Posted = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.post_audit(&who, &posted)?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::GET, ["v1", "pool"] | ["metrics"]) if !who.operator => Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "the pool status and metrics are for operators",
            )),
            (&Method::GET, ["v1", "pool"]) => ok(&c.pool_status().await),
            (&Method::GET, ["v1", "reservations"]) => {
                let days = number("days")?.map_or(busfactory_depot_core::reservations::DEFAULT_DAYS, |n| u32::try_from(n).unwrap_or(u32::MAX));
                ok(&c.reservations(&who, days)?)
            }
            (&Method::GET, ["metrics"]) => {
                let mut reply = bytes(c.pool_status().await.prometheus());
                reply.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/plain; version=0.0.4"),
                );
                Ok(reply)
            }
            (&Method::HEAD, ["v1", "snapshots", digest]) => {
                let found = is_digest(digest) && c.has_snapshot(digest)?;
                let mut reply = bytes(Bytes::new());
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
                let body: JobRequest = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                let coordinator = c.clone();
                ok(&blocking(move || coordinator.submit(&who, &body)).await?)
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
            (&Method::GET, ["v1", "events"]) => {
                let jobs = query("jobs")
                    .unwrap_or_default()
                    .split(',')
                    .map(&job)
                    .collect::<Result<Vec<_>, _>>()?;
                self.events(who, jobs, number("since")?.unwrap_or(0)).await
            }
            (&Method::GET, ["v1", "jobs", "wait"]) => {
                let timeout = number("timeout_ms")?.unwrap_or(MAX_WAIT_MS);
                let jobs = query("jobs")
                    .unwrap_or_default()
                    .split(',')
                    .map(&job)
                    .collect::<Result<Vec<_>, _>>()?;
                let all = match query("mode").as_deref() {
                    Some("all") => true,
                    Some("any") | None => false,
                    Some(_) => return Err(bad("mode is any or all")),
                };
                ok(&c.wait_many(&who, &jobs, all, timeout).await?)
            }
            (&Method::GET, ["v1", "jobs", id]) => ok(&c.status(&who, job(id)?)?),
            (&Method::GET, ["v1", "jobs", id, "wait"]) => {
                let timeout = number("timeout_ms")?.unwrap_or(MAX_WAIT_MS);
                match query("until").as_deref() {
                    Some("change") => ok(&c.wait_change(&who, job(id)?, timeout).await?),
                    None | Some("settled") => ok(&c.wait(&who, job(id)?, timeout).await?),
                    Some(_) => Err(bad("until is settled or change")),
                }
            }
            (&Method::GET, ["v1", "jobs", id, "logs"]) => {
                let cursor = number("cursor")?.unwrap_or(0);
                let max = number("max_bytes")?
                    .map_or(MAX_LOG_PAGE_BYTES, |n| u32::try_from(n).unwrap_or(u32::MAX));
                ok(&c.logs(&who, job(id)?, cursor, max).await?)
            }
            (&Method::POST, ["v1", "jobs", id, "cancel"]) => {
                let (coordinator, id) = (c.clone(), job(id)?);
                if query("force").as_deref() == Some("true") {
                    ok(&c.cancel_force(&who, id).await?)
                } else {
                    ok(&blocking(move || coordinator.cancel(&who, id)).await?)
                }
            }
            (&Method::POST, ["v1", "jobs", id, "retry"]) => {
                let id = job(id)?;
                let body: RetryRequest = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.release_cancel(&who, id).await?;
                let coordinator = c.clone();
                ok(
                    &blocking(move || coordinator.retry(&who, id, body.acknowledge_unknown))
                        .await?,
                )
            }
            (&Method::GET, ["v1", "jobs", id, "artifacts"]) => ok(&c.artifacts(&who, job(id)?)?),
            (&Method::GET, ["v1", "jobs", id, "artifacts", artifact]) => {
                let (_, path) = c.artifact(&who, job(id)?, artifact)?;
                stream(&path).await
            }
            _ => Err(DepotError::new(
                ErrorCode::NotFound,
                format!("no such endpoint: {method} {path}"),
            )),
        }
    }

    async fn runner(
        &self,
        rest: &str,
        authorization: Option<&str>,
        request: Request<Incoming>,
    ) -> Result<Reply, DepotError> {
        let method = request.method().clone();
        let segments: Vec<&str> = rest.trim_start_matches('/').split('/').collect();
        let [attempt, tail @ ..] = segments.as_slice() else {
            return Err(DepotError::new(ErrorCode::NotFound, "no such endpoint"));
        };
        let c = &self.coordinator;
        let job = c.runner(attempt, authorization)?;
        match (&method, tail) {
            (&Method::GET, ["manifest"]) => ok(&c.runner_manifest(&job)?),
            (&Method::GET, ["snapshot", "manifest"]) => {
                stream(&c.runner_snapshot(&job, "json")?).await
            }
            (&Method::GET, ["snapshot", "archive"]) => {
                stream(&c.runner_snapshot(&job, "tar.zst")?).await
            }
            (&Method::GET, ["snapshot", "extra", name, "manifest"]) => {
                stream(&c.runner_extra_snapshot(&job, name, "json")?).await
            }
            (&Method::GET, ["snapshot", "extra", name, "archive"]) => {
                stream(&c.runner_extra_snapshot(&job, name, "tar.zst")?).await
            }
            (&Method::POST, ["logs"]) => {
                let chunks: Vec<LogChunk> =
                    read_json(request.into_body(), MAX_RUNNER_JSON_BYTES).await?;
                let coordinator = c.clone();
                let ack = blocking(move || coordinator.runner_logs(&job, &chunks)).await?;
                ok(&ack)
            }
            (&Method::POST, ["report"]) => {
                let report: FinalReport =
                    read_json(request.into_body(), MAX_RUNNER_JSON_BYTES).await?;
                let coordinator = c.clone();
                blocking(move || coordinator.runner_report(&job, &report)).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::PUT, ["artifacts", digest]) => {
                self.artifact(&job, digest, request.into_body()).await?;
                Ok(bytes(Bytes::new()))
            }
            _ => Err(DepotError::new(ErrorCode::NotFound, "no such endpoint")),
        }
    }

    async fn artifact(
        &self,
        job: &JobStatus,
        digest: &str,
        mut body: Incoming,
    ) -> Result<(), DepotError> {
        if !is_digest(digest) {
            return Err(bad("the path must name a sha256 digest"));
        }
        struct One<'a>(&'a Mutex<HashSet<AttemptId>>, AttemptId);
        impl Drop for One<'_> {
            fn drop(&mut self) {
                let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                held.remove(&self.1);
            }
        }
        let attempt = job.attempt.id;
        if !self
            .uploading
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(attempt)
        {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                "this attempt is already uploading an artifact",
            ));
        }
        let _one = One(&self.uploading, attempt);
        let _slot = self
            .uploads
            .acquire()
            .await
            .map_err(|e| bad(e.to_string()))?;
        let room = self.coordinator.artifact_room(job)?;
        let temp = TempFile(
            self.coordinator
                .staging_dir()
                .join(AttemptId::new().to_string()),
        );
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("storing the upload: {e}"))
        };
        let mut file = tokio::fs::File::create(&temp.0).await.map_err(io)?;
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        let seconds = self
            .coordinator
            .config()
            .limits
            .artifact_upload_timeout_seconds;
        let receive = async {
            loop {
                let frame = tokio::time::timeout(IDLE, body.frame())
                    .await
                    .map_err(|_| bad("the upload stalled"))?;
                let Some(frame) = frame else { break };
                let Ok(data) = frame
                    .map_err(|e| bad(format!("the upload broke off: {e}")))?
                    .into_data()
                else {
                    continue;
                };
                size += data.len() as u64;
                if size > room {
                    return Err(DepotError::new(
                        ErrorCode::PayloadTooLarge,
                        "over limits.max_artifacts_per_job",
                    ));
                }
                hash.update(&data);
                file.write_all(&data).await.map_err(io)?;
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(seconds), receive)
            .await
            .map_err(|_| {
                bad("the upload took longer than limits.artifact_upload_timeout_seconds")
            })??;
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != digest {
            return Err(bad("the bytes do not have that digest"));
        }
        file.sync_all().await.map_err(io)?;
        self.coordinator.runner_artifact(job, digest, &temp.0, size)
    }

    async fn events(
        &self,
        who: Principal,
        jobs: Vec<JobId>,
        since: u64,
    ) -> Result<Reply, DepotError> {
        let coordinator = self.coordinator.clone();
        let mut seen = vec![
            Told {
                state: None,
                cursor: since,
                ended: false
            };
            jobs.len()
        ];
        let first = coordinator.events(&who, &jobs, &mut seen, 0).await?;
        let started = tokio::time::Instant::now();
        let stream = futures_util::stream::unfold(
            (Some(first), seen, false),
            move |(batch, mut seen, over)| {
                let coordinator = coordinator.clone();
                let who = who.clone();
                let jobs = jobs.clone();
                async move {
                    if over {
                        return None;
                    }
                    let (events, finished, failed) = match batch {
                        Some((events, finished)) => (events, finished, None),
                        None if started.elapsed() >= EVENTS_MAX => return None,
                        None => match coordinator
                            .events(&who, &jobs, &mut seen, MAX_WAIT_MS)
                            .await
                        {
                            Ok((events, finished)) => (events, finished, None),
                            Err(e) => (Vec::new(), true, Some(e)),
                        },
                    };
                    let mut text = String::new();
                    for event in &events {
                        let name = match event {
                            JobEvent::State { .. } => "state",
                            JobEvent::Log { .. } => "log",
                            JobEvent::End { .. } => "end",
                        };
                        let data = serde_json::to_string(event).unwrap_or_default();
                        text.push_str(&format!("event: {name}\ndata: {data}\n\n"));
                    }
                    if let Some(e) = failed {
                        let data = serde_json::to_string(&e).unwrap_or_default();
                        text.push_str(&format!("event: error\ndata: {data}\n\n"));
                    }
                    if text.is_empty() {
                        text.push_str(": keepalive\n\n");
                    }
                    let frame: Result<Frame<Bytes>, std::io::Error> =
                        Ok(Frame::data(Bytes::from(text)));
                    Some((frame, (None, seen, finished)))
                }
            },
        );
        let mut response = Response::new(StreamBody::new(stream).boxed_unsync());
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream"),
        );
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        );
        Ok(response)
    }

    async fn upload(&self, digest: &str, mut body: Incoming) -> Result<Reply, DepotError> {
        if !is_digest(digest) {
            return Err(DepotError::new(
                ErrorCode::SnapshotInvalid,
                "the path must name a sha256 digest",
            ));
        }
        let _slot = self.staging.try_acquire().map_err(|_| {
            DepotError::new(
                ErrorCode::QuotaExceeded,
                format!(
                    "too many uploads at once (limits.max_concurrent_staging is {}); try again shortly",
                    self.coordinator.config().limits.max_concurrent_staging
                ),
            )
        })?;
        let limit = parse_bytes(&self.coordinator.config().limits.max_snapshot)?;
        let temp = TempFile(
            self.coordinator
                .staging_dir()
                .join(AttemptId::new().to_string()),
        );
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("storing the upload: {e}"))
        };
        let mut file = tokio::fs::File::create(&temp.0).await.map_err(io)?;
        let mut head = Vec::new();
        let mut manifest: Option<LuggageManifest> = None;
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
                    return Err(DepotError::new(
                        ErrorCode::PayloadTooLarge,
                        "the manifest is too large",
                    ));
                }
                let Some(json) = head.get(8..8 + length) else {
                    continue;
                };
                manifest = Some(serde_json::from_slice(json).map_err(|e| {
                    DepotError::new(ErrorCode::SnapshotInvalid, format!("manifest: {e}"))
                })?);
                data = Bytes::from(head.split_off(8 + length));
            }
            stored += data.len() as u64;
            if stored > limit {
                return Err(DepotError::new(
                    ErrorCode::PayloadTooLarge,
                    format!(
                        "the snapshot ({} bytes in {} files) is over limits.max_snapshot ({limit} bytes)",
                        manifest.as_ref().map_or(0, LuggageManifest::total_bytes),
                        manifest.as_ref().map_or(0, LuggageManifest::file_count),
                    ),
                ));
            }
            file.write_all(&data).await.map_err(io)?;
        }
        let manifest = manifest.ok_or_else(|| {
            DepotError::new(
                ErrorCode::SnapshotInvalid,
                "the upload ended inside the manifest",
            )
        })?;
        file.sync_all().await.map_err(io)?;
        let (coordinator, digest) = (self.coordinator.clone(), digest.to_string());
        let staged = tokio::task::spawn_blocking(move || {
            coordinator.stage(&digest, &manifest, &temp.0, stored)
        })
        .await
        .map_err(|e| DepotError::new(ErrorCode::Internal, format!("checking the upload: {e}")))?;
        ok(&staged?)
    }
}

struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
