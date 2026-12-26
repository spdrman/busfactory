#![allow(clippy::disallowed_methods)]
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use busfactory_depot::cli::{Action, PassengerArgs};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::{
    BusesResponse, CancelResponse, FleetStatus, ImagesResponse, ListPage, ListQuery, LogPage,
    ParcelList, QueueResponse, RetryResponse, StageResponse, SubmitResponse, WaitManyResponse,
    WaitResponse,
};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{
    Availability, DepotError, OomEvidence, OutcomeKind, PassengerOutcome, PassengerRequest,
    PassengerState, PassengerStatus, Platform, ResourceRequest, TicketId,
};

const CHILD: &str = "BUSFACTORY_RUN_STATE_CHILD_774";
const SWARM_NODE_ID: &str = "x7k2m9p4q8r1s5t3u6v0w2y1z";
const QUEUED_FOUR: &str = "number 4 in the queue, waiting for room on a bus";
const QUEUED_ONE: &str = "number 1 in the queue, waiting for room on a bus";

struct Scripted {
    inner: FakeClient,
    calls: AtomicU32,
}

fn step(call: u32) -> Option<(PassengerState, Option<&'static str>)> {
    match call {
        0..=1 => Some((PassengerState::Queued, Some(QUEUED_FOUR))),
        2..=3 => Some((PassengerState::Queued, Some(QUEUED_ONE))),
        4..=250 => Some((PassengerState::Queued, Some(QUEUED_ONE))),
        251..=260 => Some((PassengerState::Running, None)),
        _ => None,
    }
}

impl Scripted {
    async fn settle(&self, passenger: TicketId) {
        let status = self.inner.status(passenger).await.unwrap();
        if status.state.is_settled() {
            return;
        }
        for state in [
            PassengerState::Queued,
            PassengerState::Submitted,
            PassengerState::Running,
            PassengerState::Collecting,
            PassengerState::Succeeded,
        ] {
            let _ = self.inner.set_state(passenger, state, None);
        }
        self.inner
            .set_outcome(
                passenger,
                PassengerOutcome {
                    outcome: OutcomeKind::Succeeded,
                    command_exit_code: Some(0),
                    error_code: None,
                    message: None,
                    oom: OomEvidence::default(),
                },
            )
            .unwrap();
    }
}

#[async_trait]
impl DepotClient for Scripted {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        archive: &Path,
    ) -> Result<StageResponse, DepotError> {
        self.inner.stage(manifest, archive).await
    }
    async fn submit(&self, request: &PassengerRequest) -> Result<SubmitResponse, DepotError> {
        self.inner.submit(request).await
    }
    async fn status(&self, passenger: TicketId) -> Result<PassengerStatus, DepotError> {
        self.inner.status(passenger).await
    }
    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        self.inner.list(query).await
    }
    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        self.inner.queue().await
    }
    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        self.inner.images().await
    }
    async fn wait(&self, passenger: TicketId, timeout_ms: u64) -> Result<WaitResponse, DepotError> {
        self.inner.wait(passenger, timeout_ms).await
    }
    async fn wait_change(
        &self,
        passenger: TicketId,
        _timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let Some((state, reason)) = step(call) else {
            self.settle(passenger).await;
            return self.inner.wait(passenger, 0).await;
        };
        let mut shown = self.inner.status(passenger).await?;
        shown.state = state;
        shown.trip.state = state;
        shown.reason = reason.map(str::to_owned);
        shown.trip.bus_id = (state == PassengerState::Running).then(|| SWARM_NODE_ID.to_owned());
        Ok(WaitResponse {
            passenger: shown,
            terminal: false,
        })
    }
    async fn wait_many(
        &self,
        passengers: &[TicketId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        self.inner.wait_many(passengers, all, timeout_ms).await
    }
    async fn logs(
        &self,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError> {
        if step(self.calls.load(Ordering::SeqCst)).is_none() {
            self.settle(passenger).await;
        }
        let page = self.inner.logs(passenger, cursor, max_bytes).await?;
        Ok(LogPage {
            eof: page.eof && step(self.calls.load(Ordering::SeqCst)).is_none(),
            ..page
        })
    }
    async fn fleet_status(&self) -> Result<FleetStatus, DepotError> {
        self.inner.fleet_status().await
    }
    async fn force_cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        self.inner.force_cancel(passenger).await
    }
    async fn cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        self.inner.cancel(passenger).await
    }
    async fn retry(
        &self,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        self.inner.retry(passenger, acknowledge_unknown).await
    }
    async fn buses(&self) -> Result<BusesResponse, DepotError> {
        self.inner.buses().await
    }
    async fn parcels(&self, passenger: TicketId) -> Result<ParcelList, DepotError> {
        self.inner.parcels(passenger).await
    }
    async fn fetch_parcel(
        &self,
        passenger: TicketId,
        parcel: &str,
        out: &mut (dyn std::io::Write + Send),
    ) -> Result<(), DepotError> {
        self.inner.fetch_parcel(passenger, parcel, out).await
    }
}

#[tokio::test(start_paused = true)]
async fn run_state_child_774() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![dir.path().to_path_buf()];
    let inner = FakeClient::new(config.clone());
    inner.set_buses(vec![serde_json::from_value(serde_json::json!({
        "id": SWARM_NODE_ID,
        "hostname": "w1",
        "platform": Platform::default(),
        "eligible": true,
        "availability": Availability::Ready,
        "total": ResourceRequest { nano_cpus: 8_000_000_000, memory_bytes: 16 << 30 },
        "reserved": null,
        "observed_at_ms": 0,
    }))
    .unwrap()]);
    let scripted = Scripted {
        inner,
        calls: AtomicU32::new(0),
    };
    let args = PassengerArgs {
        image: Some("rust".into()),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(dir.path().to_path_buf()),
        argv: vec!["true".into()],
        ..PassengerArgs::default()
    };
    let code = run_with(
        Action::Run {
            passenger: args,
            cancel_on_interrupt: false,
        },
        &config,
        &scripted,
        false,
        dir.path(),
    )
    .await;
    assert_eq!(code, 0);
}

fn what_run_printed() -> Vec<String> {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "run_state_child_774",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{stderr}");
    stderr.lines().map(str::to_owned).collect()
}

#[test]
fn run_prints_a_line_when_the_passenger_starts_running_and_names_the_bus_774() {
    let lines = what_run_printed();
    let running: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("running on w1"))
        .collect();
    assert_eq!(running.len(), 1, "{lines:#?}");
    assert!(
        lines.iter().all(|line| !line.contains(SWARM_NODE_ID)),
        "{lines:#?}"
    );
}

#[test]
fn run_prints_a_queued_reason_again_when_it_changed_but_not_within_thirty_seconds_774() {
    let lines = what_run_printed();
    let count = |text: &str| lines.iter().filter(|line| line.contains(text)).count();
    assert_eq!(count("number 4 in the queue"), 1, "{lines:#?}");
    assert_eq!(count("number 1 in the queue"), 1, "{lines:#?}");
    let four = lines
        .iter()
        .position(|line| line.contains("number 4 in the queue"))
        .unwrap();
    let one = lines
        .iter()
        .position(|line| line.contains("number 1 in the queue"))
        .unwrap();
    let running = lines
        .iter()
        .position(|line| line.contains("running on w1"))
        .unwrap_or(usize::MAX);
    assert!(four < one && one < running, "{lines:#?}");
}
