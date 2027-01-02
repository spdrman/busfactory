use std::collections::HashSet;
use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use busfactory_depot_core::api::{
    DiscoveryResponse, ImagesResponse, ListQuery, PassengerEvent, RetryRequest, MAX_LOG_PAGE_BYTES,
    MAX_WAIT_MS,
};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::error::RETRY_AFTER_SECONDS;
use busfactory_depot_core::luggage::{is_digest, LuggageManifest, Segment};
use busfactory_depot_core::report::{
    FinalReport, LogChunk, PROTOCOL_HEADER, PROTOCOL_VERSION, RUNNER_API,
};
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{
    DepotError, ErrorCode, LoadReport, PassengerRequest, PassengerStatus, TicketId, TripId,
};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Body as _, Frame, Incoming};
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
const REFUSED_BODY_TIME: Duration = Duration::from_secs(30);
const MAX_DRAINING: usize = 8;
const EVENTS_MAX: Duration = Duration::from_secs(600);

struct Api {
    coordinator: Arc<Coordinator>,
    tokens: Tokens,
    staging: Semaphore,
    uploads: Semaphore,
    uploading: Mutex<HashSet<TripId>>,
    draining: Semaphore,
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
        draining: Semaphore::new(MAX_DRAINING),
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
        let side = if version < PROTOCOL_VERSION {
            "older"
        } else {
            "newer"
        };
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
        E::IdempotencyConflict | E::InvalidState | E::RetryNeedsAcknowledge | E::LuggageExpired => {
            StatusCode::CONFLICT
        }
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
                let correlation = TripId::new().to_string();
                let reason = error.message.replace(['\n', '\r'], " ");
                tracing::info!(%method, %path, code = %error.code.as_str(), %reason, %correlation, "request refused");
                error.correlation_id = Some(correlation);
                let mut reply = json(status_of(error.code), &error);
                let retry_after = error.retry_after_seconds.or(match error.code {
                    ErrorCode::QuotaExceeded => Some(RETRY_AFTER_SECONDS),
                    _ if reply.status() == StatusCode::SERVICE_UNAVAILABLE => Some(5),
                    _ => None,
                });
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

    async fn take_load(&self, bus: &str, request: Request<Incoming>) -> Result<Reply, DepotError> {
        let report: LoadReport = read_json(request.into_body(), MAX_JSON_BYTES).await?;
        self.coordinator.report_load(bus, report.load);
        if let Some((free, total)) = report.disk_free_bytes.zip(report.disk_total_bytes) {
            self.coordinator.report_disk(bus, free, total);
        }
        if let Some((free, total)) = report
            .host_disk_free_bytes
            .zip(report.host_disk_total_bytes)
        {
            self.coordinator.report_host_disk(bus, free, total);
        }
        if let Some(bytes) = report.mem_available_bytes {
            self.coordinator.report_memory_available(bus, bytes);
        }
        if let Some(probe) = report.gpu {
            self.coordinator.report_gpu(bus, probe);
        }
        if let Some(hardware) = report.hardware {
            self.coordinator.report_hardware(bus, hardware);
        }
        if let Some(top) = report.io_top {
            self.coordinator.report_io_top(bus, top);
        }
        if !report.disk_rates.is_empty() {
            self.coordinator.report_disk_rates(bus, report.disk_rates);
        }
        ok(&serde_json::json!({ "sample_io": self.coordinator.sampling_io(bus) }))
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
                fleet: config.fleet.name.clone(),
                url: config.server.public_url.clone(),
            });
        }
        if request.method() == Method::POST && self.tokens.reports_load(authorization.as_deref()) {
            let path = request.uri().path().to_string();
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            return match segments.as_slice() {
                ["v1", "buses", bus, "load"] => self.take_load(bus, request).await,
                _ => Err(DepotError::new(
                    ErrorCode::PermissionDenied,
                    "this token only reports a bus's load",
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
        let passenger = |id: &str| id.parse::<TicketId>();
        let c = &self.coordinator;
        match (&method, segments.as_slice()) {
            (&Method::GET, ["v1", "health"]) => ok(&c.health()),
            (&Method::GET, ["v1", "buses"]) => ok(&c.buses().await),
            (&Method::GET, ["v1", "images"]) => ok(&ImagesResponse {
                images: c.config().images.clone(),
            }),
            (&Method::GET, ["v1", "queue"]) => ok(&c.queue().await?),
            (&Method::GET, ["v1", "series"]) => ok(&c.series(
                query("window").as_deref().unwrap_or("1h"),
                query("queue").as_deref(),
            )?),
            (&Method::POST, ["v1", "buses", bus, "load"]) => {
                if !who.operator {
                    return Err(DepotError::new(
                        ErrorCode::PermissionDenied,
                        "only an operator token reports a bus's load",
                    ));
                }
                self.take_load(bus, request).await
            }
            (&Method::GET, ["v1", "cache"]) => ok(&c.cache_status(&who).await?),
            (&Method::POST, ["v1", "cache", "drop-plan"]) => {
                let drop: busfactory_depot_core::api::CacheDrop =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                ok(&c.cache_drop_plan(&who, &drop)?)
            }
            (&Method::POST, ["v1", "cache", "drop"]) => {
                let drop: busfactory_depot_core::api::CacheDrop =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                ok(&c.cache_drop(&who, &drop).await?)
            }
            (&Method::GET, ["v1", "roster"]) => ok(&c.roster()?),
            (&Method::POST, ["v1", "buses", name]) => {
                let change: crate::roster::BusChange =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                let riding = c.set_bus(&who, name, &change).await?;
                ok(&serde_json::json!({ "riding": riding }))
            }
            (&Method::POST, ["v1", "buses", name, "role"]) => {
                let change: crate::roster::RoleChange =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.set_role(&who, name, &change).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::POST, ["v1", "buses", name, "role-lease"]) => {
                let lease: crate::role_lease::RoleLeaseChange =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.lease_role(&who, name, &lease).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::GET | &Method::POST, ["v1", "reload"]) => {
                if !who.operator {
                    return Err(DepotError::new(
                        ErrorCode::PermissionDenied,
                        "only an operator token reloads the coordinator's config",
                    ));
                }
                let reloaded = if method == Method::POST {
                    c.reload(&who.name)?
                } else {
                    c.pending_reload()?
                };
                ok(&crate::restart::ConfigChanges {
                    changed: reloaded.changed,
                    restart_needed: reloaded.restart_needed,
                })
            }
            (&Method::GET, ["v1", "audit"]) => {
                if !who.operator {
                    return Err(DepotError::new(
                        ErrorCode::PermissionDenied,
                        "the audit is for operators",
                    ));
                }
                ok(&c.audit_since(number("since_ms")?.unwrap_or(0))?)
            }
            (&Method::POST, ["v1", "audit"]) => {
                let posted: crate::audit::Posted =
                    read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.post_audit(&who, &posted)?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::GET, ["v1", "fleet"] | ["metrics"]) if !who.operator => Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "the fleet status and metrics are for operators",
            )),
            (&Method::GET, ["v1", "fleet"]) => ok(&c.fleet_status().await),
            (&Method::GET, ["v1", "seat_reservations"]) => {
                let days = number("days")?.map_or(
                    busfactory_depot_core::seat_reservations::DEFAULT_DAYS,
                    |n| u32::try_from(n).unwrap_or(u32::MAX),
                );
                ok(&c.seat_reservations(&who, days)?)
            }
            (&Method::GET, ["v1", "estimates"]) => {
                let days = number("days")?.map_or(
                    busfactory_depot_core::seat_reservations::DEFAULT_DAYS,
                    |n| u32::try_from(n).unwrap_or(u32::MAX),
                );
                ok(&c.estimates(&who, days)?)
            }
            (&Method::GET, ["metrics"]) => {
                let mut text = c.fleet_status().await.prometheus();
                text.push_str(&c.drive_metrics().await);
                let mut reply = bytes(text);
                reply.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/plain; version=0.0.4"),
                );
                Ok(reply)
            }
            (&Method::HEAD, ["v1", "luggage", digest]) => {
                let found = is_digest(digest) && c.has_luggage(&who.name, digest)?;
                let mut reply = bytes(Bytes::new());
                *reply.status_mut() = if found {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                };
                Ok(reply)
            }
            (&Method::PUT, ["v1", "luggage", "objects"]) => {
                self.upload_objects(&who.name, request.into_body()).await
            }
            (&Method::POST, ["v1", "luggage", digest]) => {
                if !is_digest(digest) {
                    return Err(bad("the path must name a sha256 digest"));
                }
                let manifest: LuggageManifest =
                    read_json(request.into_body(), MAX_MANIFEST_BYTES).await?;
                let (coordinator, digest, principal) =
                    (c.clone(), (*digest).to_string(), who.name.clone());
                ok(
                    &blocking(move || coordinator.luggage_needs(&principal, &digest, &manifest))
                        .await?,
                )
            }
            (&Method::PUT, ["v1", "luggage", digest]) => {
                self.upload(digest, &who.name, request.into_body()).await
            }
            (&Method::POST, ["v1", "passengers"]) => {
                let git_repo = match request
                    .headers()
                    .get(busfactory_depot_core::request::GIT_REPO_HEADER)
                {
                    None => None,
                    Some(value) => Some(
                        value
                            .to_str()
                            .ok()
                            .filter(|name| busfactory_depot_core::request::is_git_repo(name))
                            .ok_or_else(|| {
                                DepotError::new(
                                    ErrorCode::InvalidArgument,
                                    "the repo header must be owner/name or a folder name",
                                )
                            })?
                            .to_owned(),
                    ),
                };
                let body: PassengerRequest = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                let coordinator = c.clone();
                ok(
                    &blocking(move || coordinator.submit_from(&who, &body, git_repo.as_deref()))
                        .await?,
                )
            }
            (&Method::GET, ["v1", "passengers"]) => {
                let list = ListQuery {
                    state: query("state").map(|s| s.parse()).transpose()?,
                    project: query("project"),
                    driver: query("driver"),
                    cursor: query("cursor").map(|s| s.parse()).transpose()?,
                    limit: number("limit")?.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                };
                ok(&c.list(&who, &list)?)
            }
            (&Method::GET, ["v1", "events"]) => {
                let passengers = query("passengers")
                    .unwrap_or_default()
                    .split(',')
                    .map(&passenger)
                    .collect::<Result<Vec<_>, _>>()?;
                self.events(who, passengers, number("since")?.unwrap_or(0))
                    .await
            }
            (&Method::GET, ["v1", "passengers", "wait"]) => {
                let timeout = number("timeout_ms")?.unwrap_or(MAX_WAIT_MS);
                let passengers = query("passengers")
                    .unwrap_or_default()
                    .split(',')
                    .map(&passenger)
                    .collect::<Result<Vec<_>, _>>()?;
                let all = match query("mode").as_deref() {
                    Some("all") => true,
                    Some("any") | None => false,
                    Some(_) => return Err(bad("mode is any or all")),
                };
                ok(&c.wait_many(&who, &passengers, all, timeout).await?)
            }
            (&Method::GET, ["v1", "passengers", id]) => ok(&c.status(&who, passenger(id)?)?),
            (&Method::GET, ["v1", "passengers", id, "wait"]) => {
                let timeout = number("timeout_ms")?.unwrap_or(MAX_WAIT_MS);
                match query("until").as_deref() {
                    Some("change") => ok(&c.wait_change(&who, passenger(id)?, timeout).await?),
                    None | Some("settled") => ok(&c.wait(&who, passenger(id)?, timeout).await?),
                    Some(_) => Err(bad("until is settled or change")),
                }
            }
            (&Method::GET, ["v1", "passengers", id, "logs"]) => {
                let cursor = number("cursor")?.unwrap_or(0);
                let max = number("max_bytes")?
                    .map_or(MAX_LOG_PAGE_BYTES, |n| u32::try_from(n).unwrap_or(u32::MAX));
                ok(&c.logs(&who, passenger(id)?, cursor, max).await?)
            }
            (&Method::POST, ["v1", "passengers", id, "cancel"]) => {
                let (coordinator, id) = (c.clone(), passenger(id)?);
                if query("force").as_deref() == Some("true") {
                    ok(&c.cancel_force(&who, id).await?)
                } else {
                    ok(&blocking(move || coordinator.cancel(&who, id)).await?)
                }
            }
            (&Method::POST, ["v1", "passengers", id, "retry"]) => {
                let id = passenger(id)?;
                let body: RetryRequest = read_json(request.into_body(), MAX_JSON_BYTES).await?;
                c.release_cancel(&who, id).await?;
                let coordinator = c.clone();
                ok(
                    &blocking(move || coordinator.retry(&who, id, body.acknowledge_unknown))
                        .await?,
                )
            }
            (&Method::GET, ["v1", "passengers", id, "parcels"]) => {
                ok(&c.parcels(&who, passenger(id)?)?)
            }
            (&Method::GET, ["v1", "passengers", id, "parcels", parcel]) => {
                let (_, path) = c.parcel(&who, passenger(id)?, parcel)?;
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
        let [trip, tail @ ..] = segments.as_slice() else {
            return Err(DepotError::new(ErrorCode::NotFound, "no such endpoint"));
        };
        let c = &self.coordinator;
        let passenger = c.runner(trip, authorization)?;
        match (&method, tail) {
            (&Method::GET, ["manifest"]) => ok(&c.runner_manifest(&passenger)?),
            (&Method::GET, ["luggage", "manifest"]) => {
                stream(&c.runner_luggage(&passenger, "json")?).await
            }
            (&Method::GET, ["luggage", "archive"]) => {
                self.archive(c.runner_luggage(&passenger, "tar.zst")?).await
            }
            (&Method::GET, ["luggage", "extra", name, "manifest"]) => {
                stream(&c.runner_extra_luggage(&passenger, name, "json")?).await
            }
            (&Method::GET, ["luggage", "extra", name, "archive"]) => {
                self.archive(c.runner_extra_luggage(&passenger, name, "tar.zst")?)
                    .await
            }
            (&Method::POST, ["logs"]) => {
                let chunks: Vec<LogChunk> =
                    read_json(request.into_body(), MAX_RUNNER_JSON_BYTES).await?;
                let coordinator = c.clone();
                let ack = blocking(move || coordinator.runner_logs(&passenger, &chunks)).await?;
                ok(&ack)
            }
            (&Method::POST, ["report"]) => {
                let report: FinalReport =
                    read_json(request.into_body(), MAX_RUNNER_JSON_BYTES).await?;
                let coordinator = c.clone();
                blocking(move || coordinator.runner_report(&passenger, &report)).await?;
                Ok(bytes(Bytes::new()))
            }
            (&Method::PUT, ["parcels", digest]) => {
                self.parcel(&passenger, digest, request.into_body()).await?;
                Ok(bytes(Bytes::new()))
            }
            _ => Err(DepotError::new(ErrorCode::NotFound, "no such endpoint")),
        }
    }

    async fn parcel(
        &self,
        passenger: &PassengerStatus,
        digest: &str,
        mut body: Incoming,
    ) -> Result<(), DepotError> {
        if !is_digest(digest) {
            return Err(bad("the path must name a sha256 digest"));
        }
        struct One<'a>(&'a Mutex<HashSet<TripId>>, TripId);
        impl Drop for One<'_> {
            fn drop(&mut self) {
                let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                held.remove(&self.1);
            }
        }
        let trip = passenger.trip.id;
        if !self
            .uploading
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(trip)
        {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                "this trip is already uploading a parcel",
            ));
        }
        let _one = One(&self.uploading, trip);
        let _slot = self
            .uploads
            .acquire()
            .await
            .map_err(|e| bad(e.to_string()))?;
        let room = self.coordinator.parcel_room(passenger)?;
        let temp = TempFile(
            self.coordinator
                .staging_dir()
                .join(TripId::new().to_string()),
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
            .parcel_upload_timeout_seconds;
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
                        "over limits.max_parcels_per_passenger",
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
                bad("the upload took longer than limits.parcel_upload_timeout_seconds")
            })??;
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != digest {
            return Err(bad("the bytes do not have that digest"));
        }
        file.sync_all().await.map_err(io)?;
        self.coordinator
            .runner_parcel(passenger, digest, &temp.0, size)
    }

    async fn events(
        &self,
        who: Principal,
        passengers: Vec<TicketId>,
        since: u64,
    ) -> Result<Reply, DepotError> {
        let coordinator = self.coordinator.clone();
        let mut seen = vec![
            Told {
                state: None,
                cursor: since,
                ended: false
            };
            passengers.len()
        ];
        let first = coordinator.events(&who, &passengers, &mut seen, 0).await?;
        let started = tokio::time::Instant::now();
        let stream = futures_util::stream::unfold(
            (Some(first), seen, false),
            move |(batch, mut seen, over)| {
                let coordinator = coordinator.clone();
                let who = who.clone();
                let passengers = passengers.clone();
                async move {
                    if over {
                        return None;
                    }
                    let (events, finished, failed) = match batch {
                        Some((events, finished)) => (events, finished, None),
                        None if started.elapsed() >= EVENTS_MAX => return None,
                        None => match coordinator
                            .events(&who, &passengers, &mut seen, MAX_WAIT_MS)
                            .await
                        {
                            Ok((events, finished)) => (events, finished, None),
                            Err(e) => (Vec::new(), true, Some(e)),
                        },
                    };
                    let mut text = String::new();
                    for event in &events {
                        let name = match event {
                            PassengerEvent::State { .. } => "state",
                            PassengerEvent::Log { .. } => "log",
                            PassengerEvent::End { .. } => "end",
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

    fn busy(&self) -> DepotError {
        let mut error = DepotError::new(
            ErrorCode::QuotaExceeded,
            format!(
                "too many uploads at once (limits.max_concurrent_staging is {}); try again shortly",
                self.coordinator.config().limits.max_concurrent_staging
            ),
        );
        error.retry_after_seconds = Some(2);
        error
    }

    async fn drain(&self, body: &mut Incoming, limit: u64) {
        if let Ok(_reading) = self.draining.try_acquire() {
            let _ = tokio::time::timeout(REFUSED_BODY_TIME, async {
                let mut drained = 0u64;
                while drained <= limit + MAX_MANIFEST_BYTES as u64 {
                    let Ok(Some(Ok(frame))) = tokio::time::timeout(IDLE, body.frame()).await else {
                        break;
                    };
                    drained += frame.data_ref().map_or(0, |data| data.len() as u64);
                }
            })
            .await;
        }
    }

    async fn upload_objects(
        &self,
        principal: &str,
        mut body: Incoming,
    ) -> Result<Reply, DepotError> {
        let limit = parse_bytes(&self.coordinator.config().limits.max_luggage)?;
        let Ok(_slot) = self.staging.try_acquire() else {
            self.drain(&mut body, limit).await;
            return Err(self.busy());
        };
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("storing the upload: {e}"))
        };
        let mut carry = Vec::new();
        let mut current: Option<(String, u64, tokio::fs::File, TempFile)> = None;
        let (mut received, mut stored) = (0u64, 0u64);
        let mut verified: Vec<(String, TempFile, u64)> = Vec::new();
        while let Some(frame) = tokio::time::timeout(IDLE, body.frame())
            .await
            .map_err(|_| bad("the upload stalled"))?
        {
            let Ok(data) = frame
                .map_err(|e| bad(format!("the upload broke off: {e}")))?
                .into_data()
            else {
                continue;
            };
            received += data.len() as u64;
            if received > limit {
                return Err(DepotError::new(
                    ErrorCode::PayloadTooLarge,
                    format!("the upload is over limits.max_luggage ({limit} bytes)"),
                ));
            }
            let mut data = data;
            while !data.is_empty() {
                let Some((_, left, file, _)) = current.as_mut() else {
                    let want = 72 - carry.len();
                    carry.extend_from_slice(&data.split_to(want.min(data.len())));
                    if carry.len() < 72 {
                        continue;
                    }
                    let sha256 = String::from_utf8_lossy(&carry[..64]).into_owned();
                    let mut length = [0u8; 8];
                    length.copy_from_slice(&carry[64..]);
                    let length = u64::from_be_bytes(length);
                    carry.clear();
                    if !is_digest(&sha256) || length == 0 || length > limit {
                        return Err(DepotError::new(
                            ErrorCode::LuggageInvalid,
                            "an object record is malformed",
                        ));
                    }
                    let temp = TempFile(
                        self.coordinator
                            .staging_dir()
                            .join(TripId::new().to_string()),
                    );
                    let file = tokio::fs::File::create(&temp.0).await.map_err(io)?;
                    current = Some((sha256, length, file, temp));
                    continue;
                };
                let part = data.split_to((*left).min(data.len() as u64) as usize);
                *left -= part.len() as u64;
                file.write_all(&part).await.map_err(io)?;
                if *left == 0 {
                    file.sync_all().await.map_err(io)?;
                    if let Some((sha256, _, _, temp)) = current.take() {
                        let coordinator = self.coordinator.clone();
                        let path = temp.0.clone();
                        let named = sha256.clone();
                        let size =
                            blocking(move || coordinator.verify_object(&named, &path)).await?;
                        verified.push((sha256, temp, size));
                        if verified.len() >= 512 {
                            stored += self.store_verified(principal, &mut verified).await?;
                        }
                    }
                }
            }
        }
        if current.is_some() || !carry.is_empty() {
            return Err(DepotError::new(
                ErrorCode::LuggageInvalid,
                "the upload ended inside an object",
            ));
        }
        stored += self.store_verified(principal, &mut verified).await?;
        ok(&serde_json::json!({ "stored": stored }))
    }

    async fn store_verified(
        &self,
        principal: &str,
        verified: &mut Vec<(String, TempFile, u64)>,
    ) -> Result<u64, DepotError> {
        let batch: Vec<(String, std::path::PathBuf, u64)> = verified
            .iter()
            .map(|(sha256, temp, size)| (sha256.clone(), temp.0.clone(), *size))
            .collect();
        let count = batch.len() as u64;
        let coordinator = self.coordinator.clone();
        let principal = principal.to_string();
        blocking(move || coordinator.store_objects(&principal, &batch)).await?;
        verified.clear();
        Ok(count)
    }

    async fn archive(&self, path: std::path::PathBuf) -> Result<Reply, DepotError> {
        if path.exists() {
            return stream(&path).await;
        }
        let digest = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".tar.zst"))
            .unwrap_or_default()
            .to_string();
        let coordinator = self.coordinator.clone();
        let segments = blocking(move || coordinator.luggage_segments(&digest)).await?;
        let length: u64 = segments
            .iter()
            .map(|segment| match segment {
                Segment::Inline(bytes) => bytes.len() as u64,
                Segment::Object { len, .. } => *len,
            })
            .sum();
        let coordinator = self.coordinator.clone();
        let parts = futures_util::stream::iter(segments)
            .then(move |segment| {
                let coordinator = coordinator.clone();
                async move {
                    match segment {
                        Segment::Inline(bytes) => futures_util::stream::once(async move {
                            Ok::<_, std::io::Error>(Bytes::from(bytes))
                        })
                        .boxed(),
                        Segment::Object { sha256, .. } => {
                            match tokio::fs::File::open(coordinator.object_path(&sha256)).await {
                                Ok(file) => ReaderStream::new(file).boxed(),
                                Err(e) => futures_util::stream::once(async move { Err(e) }).boxed(),
                            }
                        }
                    }
                }
            })
            .flatten();
        let body = StreamBody::new(parts.map(|c| c.map(Frame::data))).boxed_unsync();
        let mut response = Response::new(body);
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, length.into());
        Ok(response)
    }

    async fn upload(
        &self,
        digest: &str,
        principal: &str,
        mut body: Incoming,
    ) -> Result<Reply, DepotError> {
        if !is_digest(digest) {
            return Err(DepotError::new(
                ErrorCode::LuggageInvalid,
                "the path must name a sha256 digest",
            ));
        }
        let config = self.coordinator.config();
        let limits = &config.limits;
        let busy = || self.busy();
        let limit = parse_bytes(&limits.max_luggage)?;
        if body.is_end_stream() {
            let (coordinator, owned, asker) = (
                self.coordinator.clone(),
                digest.to_string(),
                principal.to_string(),
            );
            if let Some(staged) = blocking(move || coordinator.restage(&asker, &owned)).await? {
                return ok(&staged);
            }
            if self.staging.available_permits() == 0 {
                return Err(busy());
            }
            let error = DepotError::new(
                ErrorCode::LuggageInvalid,
                "the upload ended inside the manifest",
            );
            tracing::debug!(%principal, %digest, "the coordinator does not hold this luggage");
            return Ok(json(status_of(error.code), &error));
        }
        let Ok(_slot) = self.staging.try_acquire() else {
            self.drain(&mut body, limit).await;
            return Err(busy());
        };
        let temp = TempFile(
            self.coordinator
                .staging_dir()
                .join(TripId::new().to_string()),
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
                    DepotError::new(ErrorCode::LuggageInvalid, format!("manifest: {e}"))
                })?);
                data = Bytes::from(head.split_off(8 + length));
            }
            stored += data.len() as u64;
            if stored > limit {
                return Err(DepotError::new(
                    ErrorCode::PayloadTooLarge,
                    format!(
                        "the luggage ({} bytes in {} files) is over limits.max_luggage ({limit} bytes)",
                        manifest.as_ref().map_or(0, LuggageManifest::total_bytes),
                        manifest.as_ref().map_or(0, LuggageManifest::file_count),
                    ),
                ));
            }
            file.write_all(&data).await.map_err(io)?;
        }
        let Some(manifest) = manifest else {
            tracing::info!(%principal, %digest, received_bytes = head.len(), "the upload ended inside the manifest");
            return Err(DepotError::new(
                ErrorCode::LuggageInvalid,
                "the upload ended inside the manifest",
            ));
        };
        file.sync_all().await.map_err(io)?;
        let (coordinator, digest, principal) = (
            self.coordinator.clone(),
            digest.to_string(),
            principal.to_string(),
        );
        let staged = tokio::task::spawn_blocking(move || {
            coordinator.stage(&principal, &digest, &manifest, &temp.0, stored)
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
