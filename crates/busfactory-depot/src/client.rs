use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot_core::api::{
    BusesResponse, CancelResponse, DiscoveryResponse, FleetStatus, ImagesResponse, ListPage,
    ListQuery, LogPage, LuggageNeeds, ParcelInfo, ParcelList, QueueResponse, RetryRequest,
    RetryResponse, StageResponse, SubmitResponse, WaitManyResponse, WaitResponse, MAX_WAIT_MS,
};
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::luggage::{EntryKind, LuggageManifest};
use busfactory_depot_core::report::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use busfactory_depot_core::request::is_safe_relative;
use busfactory_depot_core::{
    DepotError, ErrorCode, GpuProbe, LoadReport, PassengerRequest, PassengerStatus, TicketId,
    TripId,
};
use reqwest::{header, Method, RequestBuilder, Response, Url};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

pub async fn download_parcel(
    client: &dyn DepotClient,
    passenger: TicketId,
    parcel: &ParcelInfo,
    into: &Path,
) -> Result<PathBuf, DepotError> {
    let refused = |why: String| {
        DepotError::new(
            ErrorCode::InvalidArgument,
            format!("parcel {:?}: {why}", parcel.name),
        )
    };
    let io = |e: std::io::Error| refused(e.to_string());
    let name = Path::new(&parcel.name);
    let plain = name
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !is_safe_relative(&parcel.name) || !plain {
        return Err(refused("that name leaves the destination".into()));
    }
    let target = into.join(name);
    std::fs::create_dir_all(into).map_err(io)?;
    let mut dir = into.to_path_buf();
    for part in name.parent().into_iter().flat_map(Path::components) {
        dir.push(part);
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(io(e)),
            _ => {}
        }
        if !std::fs::symlink_metadata(&dir).map_err(io)?.is_dir() {
            return Err(refused(format!("{} is not a directory", dir.display())));
        }
    }
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(refused(format!("{} already exists", target.display())));
    }
    let temp = dir.join(format!(".depot-{}", TripId::new()));
    let mut out = Hashed {
        file: std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(io)?,
        hash: Sha256::new(),
        left: parcel.size,
    };
    let fetched = client.fetch_parcel(passenger, &parcel.id, &mut out).await;
    let got: String = out
        .hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let checked = fetched.and_then(|()| {
        if out.left != 0 || got != parcel.sha256 {
            return Err(refused("what arrived does not match its digest".into()));
        }
        std::fs::hard_link(&temp, &target).map_err(io)
    });
    let _ = std::fs::remove_file(&temp);
    checked.map(|()| target)
}

struct Hashed {
    file: std::fs::File,
    hash: Sha256,
    left: u64,
}

impl Write for Hashed {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let Some(left) = self.left.checked_sub(data.len() as u64) else {
            return Err(std::io::Error::other("more bytes than the parcel has"));
        };
        self.file.write_all(data)?;
        self.hash.update(data);
        self.left = left;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

pub struct HttpClient {
    http: reqwest::Client,
    base: Url,
    token: String,
}

const UPLOAD_TRIES: usize = 3;

pub const COORDINATOR_URL_ENV: &str = "DEPOT_COORDINATOR_URL";

pub fn coordinator_url(config: &DepotConfig, env: Option<&str>) -> (String, &'static str) {
    if config.chosen.is_some() {
        return (config.client.url.clone(), "--coordinator");
    }
    match env.filter(|url| !url.is_empty()) {
        Some(url) => (url.to_string(), COORDINATOR_URL_ENV),
        None => (config.client.url.clone(), "config"),
    }
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

fn unreachable(e: reqwest::Error) -> DepotError {
    DepotError::new(
        ErrorCode::CoordinatorUnavailable,
        format!("cannot reach the coordinator: {e}"),
    )
}

impl HttpClient {
    pub fn connect(config: &DepotConfig) -> Result<Self, DepotError> {
        let (url, source) =
            coordinator_url(config, std::env::var(COORDINATOR_URL_ENV).ok().as_deref());
        Self::to(config, &url, source, false)
    }

    pub async fn connect_following(config: &DepotConfig) -> Result<Self, DepotError> {
        const PROBE: Duration = Duration::from_secs(5);
        let home = Self::connect(config)?;
        let Ok(Ok(pointer)) = tokio::time::timeout(PROBE, home.pointer()).await else {
            return Ok(home);
        };
        let Some(moved) = pointer.url.filter(|moved| {
            moved.trim_end_matches('/') != home.base.as_str().trim_end_matches('/')
        }) else {
            return Ok(home);
        };
        let there = Self::to(config, &moved, "the published address", true)
            .ok()
            .filter(|_| config.client.ca_file.is_some() && moved.starts_with("https://"));
        match there {
            Some(there)
                if matches!(tokio::time::timeout(PROBE, there.buses()).await, Ok(Ok(_))) =>
            {
                eprintln!(
                    "depot: the coordinator at {} says it moved to {moved}, so I am using that; to keep it, run: busfactory depot config set client.url {moved}",
                    home.base
                );
                Ok(there)
            }
            _ => {
                eprintln!(
                    "depot: the coordinator at {} says it moved to {moved}, but I only follow an https address with client.ca_file set and a certificate from it, so I am staying here",
                    home.base
                );
                Ok(home)
            }
        }
    }

    fn to(
        config: &DepotConfig,
        url: &str,
        source: &str,
        only_the_configured_ca: bool,
    ) -> Result<Self, DepotError> {
        let client = &config.client;
        let base = Url::parse(url).map_err(|e| invalid(format!("{source} {url:?}: {e}")))?;
        let loopback = matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if base.scheme() != "https" && !(base.scheme() == "http" && loopback) {
            return Err(invalid(format!(
                "{source} {base} would send the token in the clear; use https"
            )));
        }
        let path = client.token_file.as_ref().ok_or_else(|| {
            invalid(format!(
                "client.token_file is not set in {}; it names the file holding your token",
                config.where_from()
            ))
        })?;
        let token = std::fs::read_to_string(path)
            .map_err(|e| {
                invalid(format!(
                    "cannot read {} (client.token_file of {}): {e}",
                    path.display(),
                    config.where_from()
                ))
            })?
            .trim()
            .to_string();
        let mut http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(ca) = &client.ca_file {
            http = http.tls_built_in_root_certs(!only_the_configured_ca);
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

    pub async fn pointer(&self) -> Result<DiscoveryResponse, DepotError> {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend([".well-known", "depot"]);
        }
        Self::json(self.http.get(url).header(PROTOCOL_HEADER, PROTOCOL_VERSION)).await
    }

    pub async fn report_load(
        &self,
        bus: &str,
        load: &BusLoad,
        gpu: Option<GpuProbe>,
    ) -> Result<(), DepotError> {
        self.send_report(
            bus,
            &LoadReport {
                load: *load,
                mem_available_bytes: None,
                disk_free_bytes: None,
                disk_total_bytes: None,
                host_disk_free_bytes: None,
                host_disk_total_bytes: None,
                gpu,
                hardware: None,
                io_top: None,
                disk_rates: Vec::new(),
            },
        )
        .await
        .map(drop)
    }

    pub async fn send_report(&self, bus: &str, report: &LoadReport) -> Result<bool, DepotError> {
        let body = serde_json::to_vec(report)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("load: {e}")))?;
        let answer = Self::send(self.call(Method::POST, &["buses", bus, "load"]).body(body))
            .await?
            .bytes()
            .await
            .map_err(unreachable)?;
        Ok(serde_json::from_slice::<serde_json::Value>(&answer)
            .ok()
            .and_then(|v| v.get("sample_io")?.as_bool())
            .unwrap_or(false))
    }

    pub async fn audit(&self, from_ms: u64) -> Result<Vec<crate::audit::Entry>, DepotError> {
        Self::json(
            self.call(Method::GET, &["audit"])
                .query(&[("since_ms", from_ms.to_string())]),
        )
        .await
    }

    pub async fn post_audit(&self, posted: &crate::audit::Posted) -> Result<(), DepotError> {
        let body = serde_json::to_vec(posted)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("audit: {e}")))?;
        Self::send(self.call(Method::POST, &["audit"]).body(body))
            .await
            .map(drop)
    }

    pub async fn roster(&self) -> Result<Vec<crate::roster::Member>, DepotError> {
        Self::json(self.call(Method::GET, &["roster"])).await
    }

    pub async fn set_bus(
        &self,
        name: &str,
        change: &crate::roster::BusChange,
    ) -> Result<usize, DepotError> {
        let body = serde_json::to_vec(change)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("bus: {e}")))?;
        let answer = Self::send(self.call(Method::POST, &["buses", name]).body(body))
            .await?
            .bytes()
            .await
            .map_err(unreachable)?;
        Ok(serde_json::from_slice::<serde_json::Value>(&answer)
            .ok()
            .and_then(|v| v.get("riding")?.as_u64())
            .map_or(0, |riding| usize::try_from(riding).unwrap_or(usize::MAX)))
    }

    pub async fn set_role(
        &self,
        name: &str,
        change: &crate::roster::RoleChange,
    ) -> Result<(), DepotError> {
        let body = serde_json::to_vec(change)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("bus: {e}")))?;
        Self::send(self.call(Method::POST, &["buses", name, "role"]).body(body))
            .await
            .map(drop)
    }

    pub async fn lease_role(
        &self,
        name: &str,
        lease: &crate::role_lease::RoleLeaseChange,
    ) -> Result<(), DepotError> {
        let body = serde_json::to_vec(lease)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("bus: {e}")))?;
        Self::send(
            self.call(Method::POST, &["buses", name, "role-lease"])
                .body(body),
        )
        .await
        .map(drop)
    }

    pub async fn pending_reload(&self) -> Result<crate::restart::ConfigChanges, DepotError> {
        Self::json(self.call(Method::GET, &["reload"])).await
    }

    pub async fn reload(&self) -> Result<crate::restart::ConfigChanges, DepotError> {
        Self::json(self.call(Method::POST, &["reload"])).await
    }

    fn call(&self, method: Method, segments: &[&str]) -> RequestBuilder {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().push("v1").extend(segments);
        }
        self.http
            .request(method, url)
            .bearer_auth(&self.token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
    }

    async fn send(request: RequestBuilder) -> Result<Response, DepotError> {
        Self::answer(request.send().await.map_err(unreachable)?).await
    }

    async fn answer(response: Response) -> Result<Response, DepotError> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let hint = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let body = response.bytes().await.map_err(unreachable)?;
        let mut error: DepotError = serde_json::from_slice(&body).unwrap_or_else(|_| {
            DepotError::new(
                ErrorCode::CoordinatorUnavailable,
                format!("the coordinator answered {status}"),
            )
        });
        error.retry_after_seconds = error.retry_after_seconds.or(hint);
        Err(error)
    }

    async fn json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, DepotError> {
        let body = Self::send(request)
            .await?
            .bytes()
            .await
            .map_err(unreachable)?;
        serde_json::from_slice(&body).map_err(|e| {
            DepotError::new(
                ErrorCode::Internal,
                format!("the coordinator's answer does not parse: {e}"),
            )
        })
    }
}

#[async_trait]
impl DepotClient for HttpClient {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        archive: &Path,
    ) -> Result<StageResponse, DepotError> {
        let digest = manifest.digest();
        let json = serde_json::to_vec(manifest)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("manifest: {e}")))?;
        let io = |e: std::io::Error| {
            DepotError::new(
                ErrorCode::LuggageInvalid,
                format!("cannot read {}: {e}", archive.display()),
            )
        };
        let mut head = (json.len() as u64).to_be_bytes().to_vec();
        head.extend(json);
        let probe = || async {
            match Self::json(
                self.call(Method::PUT, &["luggage", &digest])
                    .body(Vec::new()),
            )
            .await
            {
                Err(e) if e.code == ErrorCode::LuggageInvalid => Ok(None),
                other => other.map(Some),
            }
        };
        if let Some(staged) = probe().await? {
            return Ok(staged);
        }
        let manifest_json = head[8..].to_vec();
        let spool = std::path::PathBuf::from(format!("{}.objects", archive.display()));
        let by_files = async {
            for _ in 0..UPLOAD_TRIES {
                let answered = Self::send(
                    self.call(Method::POST, &["luggage", &digest])
                        .body(manifest_json.clone()),
                )
                .await?
                .bytes()
                .await
                .map_err(unreachable)?;
                let Ok(needs) = serde_json::from_slice::<LuggageNeeds>(&answered) else {
                    return Err(DepotError::new(
                        ErrorCode::NotFound,
                        "this coordinator stores whole luggage only",
                    ));
                };
                if let Some(staged) = needs.staged {
                    return Ok(staged);
                }
                let (from, to, wanted) = (archive.to_path_buf(), spool.clone(), needs.missing);
                let sha_of: std::collections::HashMap<String, String> = manifest
                    .entries
                    .iter()
                    .filter_map(|entry| match &entry.kind {
                        EntryKind::File { sha256, .. } => {
                            Some((entry.path.clone(), sha256.clone()))
                        }
                        EntryKind::Symlink { .. } => None,
                    })
                    .collect();
                tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                    use std::io::{Seek, SeekFrom};
                    let mut wanted: std::collections::HashSet<String> =
                        wanted.into_iter().collect();
                    let mut out = std::fs::File::create(&to)?;
                    let mut tar =
                        tar::Archive::new(zstd::Decoder::new(std::fs::File::open(from)?)?);
                    for entry in tar.entries()? {
                        let mut entry = entry?;
                        let path = entry.path()?.to_string_lossy().into_owned();
                        let Some(sha256) = sha_of.get(&path).filter(|sha| wanted.remove(*sha))
                        else {
                            continue;
                        };
                        out.write_all(sha256.as_bytes())?;
                        let at = out.stream_position()?;
                        out.write_all(&[0u8; 8])?;
                        zstd::stream::copy_encode(&mut entry, &mut out, 3)?;
                        let end = out.stream_position()?;
                        out.seek(SeekFrom::Start(at))?;
                        out.write_all(&(end - at - 8).to_be_bytes())?;
                        out.seek(SeekFrom::Start(end))?;
                    }
                    Ok(())
                })
                .await
                .map_err(|e| DepotError::new(ErrorCode::Internal, format!("spooling files: {e}")))?
                .map_err(io)?;
                let file = tokio::fs::File::open(&spool).await.map_err(io)?;
                let size = file.metadata().await.map_err(io)?.len();
                let sent = self
                    .call(Method::PUT, &["luggage", "objects"])
                    .header(header::CONTENT_LENGTH, size)
                    .body(reqwest::Body::wrap_stream(ReaderStream::new(file)))
                    .send()
                    .await;
                match sent {
                    Ok(response) => {
                        Self::answer(response).await?;
                    }
                    Err(e) if e.is_connect() => return Err(unreachable(e)),
                    Err(e) => match probe().await {
                        Ok(Some(staged)) => return Ok(staged),
                        Err(refused) if refused.code == ErrorCode::QuotaExceeded => {
                            return Err(refused)
                        }
                        Err(_) => return Err(unreachable(e)),
                        Ok(None) => {}
                    },
                }
            }
            Err(DepotError::new(
                ErrorCode::Internal,
                "the coordinator still lacks files of this luggage",
            ))
        };
        let by_files = by_files.await;
        let _ = tokio::fs::remove_file(&spool).await;
        match by_files {
            Err(e) if e.code == ErrorCode::NotFound => {}
            other => return other,
        }
        let mut broken = None;
        for _ in 0..UPLOAD_TRIES {
            let file = tokio::fs::File::open(archive).await.map_err(io)?;
            let size = file.metadata().await.map_err(io)?.len();
            let body = reqwest::Body::wrap_stream(ReaderStream::new(
                std::io::Cursor::new(head.clone()).chain(file),
            ));
            let sent = self
                .call(Method::PUT, &["luggage", &digest])
                .header(header::CONTENT_LENGTH, head.len() as u64 + size)
                .body(body)
                .send()
                .await;
            let failed = match sent {
                Ok(response) => {
                    let body = Self::answer(response).await?.bytes().await;
                    return serde_json::from_slice(&body.map_err(unreachable)?).map_err(|e| {
                        DepotError::new(
                            ErrorCode::Internal,
                            format!("the coordinator's answer does not parse: {e}"),
                        )
                    });
                }
                Err(e) if e.is_connect() => return Err(unreachable(e)),
                Err(e) => e,
            };
            match probe().await {
                Ok(Some(staged)) => return Ok(staged),
                Err(refused) if refused.code == ErrorCode::QuotaExceeded => return Err(refused),
                Err(_) => return Err(unreachable(failed)),
                Ok(None) => broken = Some(failed),
            }
        }
        Err(broken.map_or_else(
            || DepotError::new(ErrorCode::Internal, "no upload was tried"),
            unreachable,
        ))
    }

    async fn submit(&self, request: &PassengerRequest) -> Result<SubmitResponse, DepotError> {
        self.submit_for_repo(request, None).await
    }

    async fn submit_for_repo(
        &self,
        request: &PassengerRequest,
        git_repo: Option<&str>,
    ) -> Result<SubmitResponse, DepotError> {
        let body = serde_json::to_vec(request)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("request: {e}")))?;
        let mut call = self.call(Method::POST, &["passengers"]).body(body);
        if let Some(repo) = git_repo {
            call = call.header(busfactory_depot_core::request::GIT_REPO_HEADER, repo);
        }
        Self::json(call)
            .await
            .map_err(|e| {
                if e.message.contains("unknown field `alternatives`") {
                    return DepotError::new(
                        ErrorCode::InvalidArgument,
                        busfactory_depot_core::fallback::OLDER_COORDINATOR,
                    );
                }
                if e.message.contains("unknown field `group`") {
                    return DepotError::new(
                        ErrorCode::InvalidArgument,
                        "this fleet's coordinator is older than this client and has no groups; drop --group (and unset DEPOT_GROUP) or update the coordinator",
                    );
                }
                if e.message.contains("unknown field `queue`") {
                    return DepotError::new(
                        ErrorCode::InvalidArgument,
                        "this fleet's coordinator is older than this client and has no named queues; drop --queue or update the coordinator",
                    );
                }
                e
            })
    }

    async fn status(&self, passenger: TicketId) -> Result<PassengerStatus, DepotError> {
        Self::json(self.call(Method::GET, &["passengers", &passenger.to_string()])).await
    }

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        let pairs: Vec<(&str, String)> = [
            ("state", query.state.map(|s| s.as_str().to_string())),
            ("project", query.project.clone()),
            ("driver", query.driver.clone()),
            ("cursor", query.cursor.map(|c| c.to_string())),
            ("limit", query.limit.map(|l| l.to_string())),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect();
        Self::json(self.call(Method::GET, &["passengers"]).query(&pairs)).await
    }

    async fn wait(&self, passenger: TicketId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        let timeout_ms = timeout_ms.min(MAX_WAIT_MS);
        let request = self
            .call(Method::GET, &["passengers", &passenger.to_string(), "wait"])
            .query(&[("timeout_ms", timeout_ms)])
            .timeout(Duration::from_millis(timeout_ms) + Duration::from_secs(15));
        Self::json(request).await
    }

    async fn wait_change(
        &self,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        let timeout_ms = timeout_ms.min(MAX_WAIT_MS);
        let request = self
            .call(Method::GET, &["passengers", &passenger.to_string(), "wait"])
            .query(&[
                ("timeout_ms", timeout_ms.to_string()),
                ("until", "change".into()),
            ])
            .timeout(Duration::from_millis(timeout_ms) + Duration::from_secs(15));
        Self::json(request).await
    }

    async fn wait_many(
        &self,
        passengers: &[TicketId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        let timeout_ms = timeout_ms.min(MAX_WAIT_MS);
        let ids: Vec<String> = passengers.iter().map(TicketId::to_string).collect();
        let request = self
            .call(Method::GET, &["passengers", "wait"])
            .query(&[
                ("passengers", ids.join(",")),
                ("mode", if all { "all" } else { "any" }.to_string()),
                ("timeout_ms", timeout_ms.to_string()),
            ])
            .timeout(Duration::from_millis(timeout_ms) + Duration::from_secs(15));
        Self::json(request).await
    }

    async fn logs(
        &self,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError> {
        let request = self
            .call(Method::GET, &["passengers", &passenger.to_string(), "logs"])
            .query(&[("cursor", cursor), ("max_bytes", u64::from(max_bytes))]);
        Self::json(request).await
    }

    async fn cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        Self::json(self.call(
            Method::POST,
            &["passengers", &passenger.to_string(), "cancel"],
        ))
        .await
    }

    async fn force_cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        let request = self
            .call(
                Method::POST,
                &["passengers", &passenger.to_string(), "cancel"],
            )
            .query(&[("force", "true")]);
        Self::json(request).await
    }

    async fn retry(
        &self,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        let body = serde_json::to_vec(&RetryRequest {
            acknowledge_unknown,
        })
        .map_err(|e| DepotError::new(ErrorCode::Internal, format!("request: {e}")))?;
        Self::json(
            self.call(
                Method::POST,
                &["passengers", &passenger.to_string(), "retry"],
            )
            .body(body),
        )
        .await
    }

    async fn buses(&self) -> Result<BusesResponse, DepotError> {
        Self::json(self.call(Method::GET, &["buses"])).await
    }

    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        Self::json(self.call(Method::GET, &["queue"])).await
    }

    async fn cache_status(&self) -> Result<busfactory_depot_core::api::CacheStatus, DepotError> {
        Self::json(self.call(Method::GET, &["cache"])).await
    }

    async fn cache_drop_plan(
        &self,
        drop: &busfactory_depot_core::api::CacheDrop,
    ) -> Result<busfactory_depot_core::api::CacheDropped, DepotError> {
        let body = serde_json::to_vec(drop)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("cache drop: {e}")))?;
        Self::json(self.call(Method::POST, &["cache", "drop-plan"]).body(body)).await
    }

    async fn cache_drop(
        &self,
        drop: &busfactory_depot_core::api::CacheDrop,
    ) -> Result<busfactory_depot_core::api::CacheDropped, DepotError> {
        let body = serde_json::to_vec(drop)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("cache drop: {e}")))?;
        Self::json(self.call(Method::POST, &["cache", "drop"]).body(body)).await
    }

    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        Self::json(self.call(Method::GET, &["images"])).await
    }

    async fn fleet_status(&self) -> Result<FleetStatus, DepotError> {
        Self::json(self.call(Method::GET, &["fleet"])).await
    }

    async fn series(
        &self,
        window: &str,
        queue: Option<&str>,
    ) -> Result<busfactory_depot_core::api::SeriesResponse, DepotError> {
        let mut query = vec![("window", window)];
        query.extend(queue.map(|name| ("queue", name)));
        Self::json(self.call(Method::GET, &["series"]).query(&query)).await
    }

    async fn seat_reservations(
        &self,
        days: u32,
    ) -> Result<busfactory_depot_core::seat_reservations::SeatReservationReport, DepotError> {
        Self::json(
            self.call(Method::GET, &["seat_reservations"])
                .query(&[("days", days)]),
        )
        .await
    }

    async fn estimates(
        &self,
        days: u32,
    ) -> Result<busfactory_depot_core::estimates::EstimatesReport, DepotError> {
        Self::json(
            self.call(Method::GET, &["estimates"])
                .query(&[("days", days)]),
        )
        .await
    }

    async fn parcels(&self, passenger: TicketId) -> Result<ParcelList, DepotError> {
        Self::json(self.call(
            Method::GET,
            &["passengers", &passenger.to_string(), "parcels"],
        ))
        .await
    }

    async fn fetch_parcel(
        &self,
        passenger: TicketId,
        parcel: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError> {
        let request = self.call(
            Method::GET,
            &["passengers", &passenger.to_string(), "parcels", parcel],
        );
        let mut response = Self::send(request).await?;
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            out.write_all(&chunk).map_err(|e| {
                DepotError::new(ErrorCode::Internal, format!("writing the parcel: {e}"))
            })?;
        }
        Ok(())
    }
}
