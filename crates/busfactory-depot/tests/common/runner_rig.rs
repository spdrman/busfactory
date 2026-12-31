//! A coordinator with runners over a fake fleet, serving on loopback, and the calls a runner makes.
#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::ParcelInfo;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::report::{
    FinalReport, LogChunk, LogStream, Termination, RUNNER_API, TRIP_ENV,
};
use busfactory_depot_core::{
    ParcelPattern, PassengerRequest, PassengerState, PassengerStatus, ResourceRequest, TicketId,
};
use reqwest::{Method, StatusCode};
use sha2::{Digest, Sha256};

pub const GIB: u64 = 1 << 30;

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub clock: Arc<FakeClock>,
    pub backend: Arc<FakeDriver>,
    pub coordinator: Arc<Coordinator>,
    pub url: String,
    pub http: reqwest::Client,
    pub stop: Arc<tokio::sync::Notify>,
}

/// One trip as its runner knows it.
pub struct Trip {
    pub passenger: TicketId,
    pub name: String,
    pub spec: Launch,
    pub base: String,
    pub token: String,
}

pub fn operator() -> Principal {
    Principal {
        name: "local".into(),
        operator: true,
    }
}

pub async fn rig_with(change: impl FnOnce(&mut DepotConfig, &Path)) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(100 * 86_400_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some(url.clone());
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    change(&mut config, dir.path());
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    let tokens = Tokens::load_or_create(&coordinator.config().server.state_dir).unwrap();
    let stop = Arc::new(tokio::sync::Notify::new());
    let stopped = stop.clone();
    tokio::spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        async move { stopped.notified().await },
    ));
    Rig {
        stop,
        dir,
        clock,
        backend,
        coordinator,
        url,
        http: reqwest::Client::new(),
    }
}

pub async fn rig() -> Rig {
    rig_with(|_, _| {}).await
}

pub fn request(key: &str, parcels: &[(&str, bool)]) -> PassengerRequest {
    let mut request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "env": {"RUST_BACKTRACE": "1"},
    }))
    .unwrap();
    request.parcels = parcels
        .iter()
        .map(|&(glob, required)| ParcelPattern {
            glob: glob.into(),
            required,
        })
        .collect();
    request
}

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn info(id: &str, name: &str, bytes: &[u8]) -> ParcelInfo {
    ParcelInfo {
        id: id.into(),
        name: name.into(),
        size: bytes.len() as u64,
        sha256: digest(bytes),
    }
}

pub fn chunk(seq: u64, data: &str) -> LogChunk {
    LogChunk {
        seq,
        stream: LogStream::Stdout,
        data: data.into(),
        at_ms: 1,
    }
}

impl Rig {
    pub async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.cache_upkeep().await.unwrap();
    }

    pub fn status(&self, passenger: TicketId) -> PassengerStatus {
        self.coordinator.status(&operator(), passenger).unwrap()
    }

    pub fn state(&self, passenger: TicketId) -> PassengerState {
        self.status(passenger).state
    }

    /// Submits and reconciles until the task is running.
    pub async fn start(&self, request: PassengerRequest) -> Trip {
        let passenger = self
            .coordinator
            .submit(&operator(), &request)
            .unwrap()
            .ticket_id;
        self.tick().await;
        self.tick().await;
        self.trip(passenger)
    }

    pub fn trip(&self, passenger: TicketId) -> Trip {
        let status = self.status(passenger);
        let name = service_name("local", passenger, status.trip.number);
        let spec = self.backend.spec(&name).expect("a service");
        let id = spec.env[TRIP_ENV].clone();
        let token = spec.secrets[0].data.clone().unwrap();
        Trip {
            passenger,
            name,
            base: format!("{}{RUNNER_API}/{id}", self.url),
            token,
            spec,
        }
    }

    pub async fn send(
        &self,
        method: Method,
        url: String,
        token: &str,
        body: Vec<u8>,
    ) -> StatusCode {
        self.http
            .request(method, url)
            .bearer_auth(token)
            .header("depot-protocol", "3")
            .body(body)
            .send()
            .await
            .unwrap()
            .status()
    }

    pub async fn logs(&self, a: &Trip, chunks: &[LogChunk]) -> StatusCode {
        let body = serde_json::to_vec(chunks).unwrap();
        self.send(Method::POST, format!("{}/logs", a.base), &a.token, body)
            .await
    }

    pub async fn upload(&self, a: &Trip, path_digest: &str, bytes: &[u8]) -> StatusCode {
        let url = format!("{}/parcels/{path_digest}", a.base);
        self.send(Method::PUT, url, &a.token, bytes.to_vec()).await
    }

    pub async fn report(&self, a: &Trip, report: &FinalReport) -> StatusCode {
        let body = serde_json::to_vec(report).unwrap();
        self.send(Method::POST, format!("{}/report", a.base), &a.token, body)
            .await
    }

    /// An HTTP client holding the operator's token.
    pub fn client(&self) -> HttpClient {
        let mut config = DepotConfig::default();
        config.client.url = self.url.clone();
        config.client.token_file = Some(
            self.coordinator
                .config()
                .server
                .state_dir
                .join("client.token"),
        );
        HttpClient::connect(&config).unwrap()
    }

    /// The task ends as the engine sees it, then two passes.
    pub async fn finish(&self, a: &Trip, exit_code: i32) {
        self.backend.finish(&a.name, exit_code);
        self.tick().await;
        self.tick().await;
    }
}

impl Trip {
    /// A report of a command that exited with `code`.
    pub fn exited(&self, rig: &Rig, code: i32) -> FinalReport {
        let status = rig.status(self.passenger);
        FinalReport {
            ticket_id: self.passenger,
            trip_id: status.trip.id,
            termination: Termination::Exited,
            command_exit_code: Some(code),
            signal: None,
            started_at_ms: 1,
            finished_at_ms: 2,
            last_log_seq: 0,
            logs_truncated: false,
            parcels: Vec::new(),
            parcel_counts: Vec::new(),
            missing_parcels: Vec::new(),
            oom_killed: false,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
            cpu_usec: None,
            memory_stall_percent: None,
            refault_bytes: None,
            message: None,
            collection_error: None,
            cache: None,
            keep: None,
        }
    }
}
