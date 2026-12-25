#[path = "common/runner_rig.rs"]
mod rig;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cli::{Action, DepotCli, PassengerArgs};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::{
    BusesResponse, CancelResponse, ImagesResponse, ListPage, ListQuery, LogPage, ParcelList,
    QueueResponse, RetryResponse, StageResponse, SubmitResponse, WaitManyResponse, WaitResponse,
};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{
    DepotError, ErrorCode, OomEvidence, OutcomeKind, PassengerOutcome, PassengerState,
    PassengerStatus, TicketId,
};
use clap::Parser;
use rig::{chunk, operator, request, rig, Rig};

async fn settles_within<T>(
    what: &str,
    seconds: u64,
    future: impl std::future::Future<Output = T>,
) -> T {
    tokio::time::timeout(Duration::from_secs(seconds), future)
        .await
        .unwrap_or_else(|_| panic!("{what} did not return in {seconds}s"))
}

async fn two_running(rig: &Rig) -> (rig::Trip, rig::Trip) {
    let a = rig.start(request("a", &[])).await;
    let b = rig.start(request("b", &[])).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Running);
    assert_eq!(rig.state(b.passenger), PassengerState::Running);
    (a, b)
}

#[tokio::test]
async fn j598_a_change_wait_returns_when_output_arrives_and_the_passenger_has_not_ended() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let coordinator = rig.coordinator.clone();
    let passenger = a.passenger;
    let waiter = tokio::spawn(async move {
        coordinator
            .wait_change(&operator(), passenger, 20_000)
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.logs(&a, &[chunk(1, "hello\n")]).await;
    let woke = settles_within("wait_change", 5, waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(!woke.terminal);
    assert_eq!(woke.passenger.state, PassengerState::Running);
}

#[tokio::test]
async fn j598_a_change_wait_returns_when_the_passenger_moves_on() {
    let rig = rig().await;
    let passenger = rig
        .coordinator
        .submit(&operator(), &request("a", &[]))
        .unwrap()
        .ticket_id;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    let coordinator = rig.coordinator.clone();
    let waiter = tokio::spawn(async move {
        coordinator
            .wait_change(&operator(), passenger, 20_000)
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.tick().await;
    rig.tick().await;
    let woke = settles_within("wait_change", 5, waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(!woke.terminal);
    assert_ne!(woke.passenger.state, PassengerState::Queued);
}

#[tokio::test]
async fn j598_a_change_wait_ignores_what_happens_to_other_passengers() {
    let rig = rig().await;
    let (a, b) = two_running(&rig).await;
    let coordinator = rig.coordinator.clone();
    let passenger = a.passenger;
    let started = tokio::time::Instant::now();
    let waiter =
        tokio::spawn(async move { coordinator.wait_change(&operator(), passenger, 1_000).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.logs(&b, &[chunk(1, "not yours\n")]).await;
    let woke = settles_within("wait_change", 5, waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(!woke.terminal);
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "woke for another passenger's output after {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn j598_wait_any_returns_as_soon_as_one_passenger_settles_and_says_where_the_other_stands() {
    let rig = rig().await;
    let (a, b) = two_running(&rig).await;
    let coordinator = rig.coordinator.clone();
    let passengers = [a.passenger, b.passenger];
    let waiter = tokio::spawn(async move {
        coordinator
            .wait_many(&operator(), &passengers, false, 20_000)
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.finish(&a, 0).await;
    let woke = settles_within("wait_many", 5, waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(woke.done);
    assert_eq!(woke.passengers.len(), 2);
    assert!(woke.passengers[0].terminal);
    assert_eq!(woke.passengers[0].passenger.id, a.passenger);
    assert!(!woke.passengers[1].terminal);
    assert_eq!(woke.passengers[1].passenger.id, b.passenger);
}

#[tokio::test]
async fn j598_wait_all_holds_until_the_last_one_settles() {
    let rig = rig().await;
    let (a, b) = two_running(&rig).await;
    let coordinator = rig.coordinator.clone();
    let passengers = [a.passenger, b.passenger];
    let waiter = tokio::spawn(async move {
        coordinator
            .wait_many(&operator(), &passengers, true, 20_000)
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.finish(&a, 0).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "one of two is not all");
    rig.finish(&b, 1).await;
    let woke = settles_within("wait_many", 5, waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(woke.done);
    assert!(woke.passengers.iter().all(|w| w.terminal));
}

#[tokio::test]
async fn j598_a_many_wait_that_runs_out_of_time_says_not_done_and_leaves_the_passengers_alone() {
    let rig = rig().await;
    let (a, b) = two_running(&rig).await;
    let woke = rig
        .coordinator
        .wait_many(&operator(), &[a.passenger, b.passenger], false, 200)
        .await
        .unwrap();
    assert!(!woke.done);
    assert!(woke.passengers.iter().all(|w| !w.terminal));
    assert_eq!(rig.state(a.passenger), PassengerState::Running);
}

#[tokio::test]
async fn j598_a_many_wait_needs_between_one_and_sixty_four_passengers_that_are_yours() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let empty = rig
        .coordinator
        .wait_many(&operator(), &[], false, 10)
        .await
        .unwrap_err();
    assert_eq!(empty.code, ErrorCode::InvalidArgument);
    let many: Vec<TicketId> = (0..65).map(|_| a.passenger).collect();
    let too_many = rig
        .coordinator
        .wait_many(&operator(), &many, false, 10)
        .await
        .unwrap_err();
    assert_eq!(too_many.code, ErrorCode::InvalidArgument);
    let stranger = Principal {
        name: "mallory".into(),
        operator: false,
    };
    let denied = rig
        .coordinator
        .wait_many(&stranger, &[a.passenger], false, 10)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    let missing = rig
        .coordinator
        .wait_many(&operator(), &[a.passenger, TicketId::new()], false, 10)
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn j598_the_http_client_waits_on_many_passengers_and_on_a_change_with_one_request_each() {
    let rig = rig().await;
    let (a, b) = two_running(&rig).await;
    let client = rig.client();
    let passengers = [a.passenger, b.passenger];
    let any = tokio::spawn({
        let client = rig.client();
        async move { client.wait_many(&passengers, false, 20_000).await }
    });
    let change = tokio::spawn({
        let client = rig.client();
        let passenger = b.passenger;
        async move { client.wait_change(passenger, 20_000).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    rig.logs(&b, &[chunk(1, "x\n")]).await;
    let changed = settles_within("wait_change over http", 5, change)
        .await
        .unwrap()
        .unwrap();
    assert!(!changed.terminal);
    assert!(!any.is_finished());
    rig.finish(&a, 0).await;
    let one = settles_within("wait_many over http", 5, any)
        .await
        .unwrap()
        .unwrap();
    assert!(one.done);
    assert_eq!(one.passengers.len(), 2);
    let expired = client.wait_many(&[b.passenger], true, 150).await.unwrap();
    assert!(!expired.done);
}

struct Counting {
    inner: FakeClient,
    logs: AtomicU32,
    waits: AtomicU32,
    changes: Mutex<Vec<u64>>,
}

#[async_trait]
impl DepotClient for Counting {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        archive: &std::path::Path,
    ) -> Result<StageResponse, DepotError> {
        self.inner.stage(manifest, archive).await
    }
    async fn submit(
        &self,
        request: &busfactory_depot_core::PassengerRequest,
    ) -> Result<SubmitResponse, DepotError> {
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
        self.waits.fetch_add(1, Ordering::SeqCst);
        self.inner.wait(passenger, timeout_ms).await
    }
    async fn wait_change(
        &self,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        self.changes.lock().unwrap().push(timeout_ms);
        tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
        self.inner.wait(passenger, 0).await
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
        self.logs.fetch_add(1, Ordering::SeqCst);
        self.inner.logs(passenger, cursor, max_bytes).await
    }
    async fn fleet_status(&self) -> Result<busfactory_depot_core::api::FleetStatus, DepotError> {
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

fn config(root: &std::path::Path) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![root.to_path_buf()];
    config
}

fn run_args(root: &std::path::Path) -> PassengerArgs {
    PassengerArgs {
        image: Some("rust".into()),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(root.to_path_buf()),
        argv: vec!["true".into()],
        ..PassengerArgs::default()
    }
}

#[tokio::test(start_paused = true)]
async fn j598_run_waits_for_a_queued_passenger_with_long_held_requests_not_a_half_second_loop() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let config = config(dir.path());
    let counting = Counting {
        inner: FakeClient::new(config.clone()),
        logs: AtomicU32::new(0),
        waits: AtomicU32::new(0),
        changes: Mutex::new(Vec::new()),
    };
    let ran = tokio::time::timeout(
        Duration::from_secs(120),
        run_with(
            Action::Run {
                passenger: run_args(dir.path()),
                cancel_on_interrupt: false,
            },
            &config,
            &counting,
            false,
            dir.path(),
        ),
    )
    .await;
    assert!(
        ran.is_err(),
        "a passenger nobody starts keeps the follow going"
    );
    let held = counting.changes.lock().unwrap().clone();
    assert!(!held.is_empty(), "the follow never held a change wait");
    assert!(held.iter().all(|ms| *ms >= 20_000), "{held:?}");
    assert_eq!(counting.waits.load(Ordering::SeqCst), 0);
    assert!(
        counting.logs.load(Ordering::SeqCst) <= 12,
        "{} log requests in two minutes",
        counting.logs.load(Ordering::SeqCst)
    );
}

fn settle(fake: &FakeClient, passenger: TicketId, exit_code: i32) {
    for state in [
        PassengerState::Submitted,
        PassengerState::Running,
        PassengerState::Collecting,
    ] {
        fake.set_state(passenger, state, None).unwrap();
    }
    let ok = exit_code == 0;
    fake.set_state(
        passenger,
        if ok {
            PassengerState::Succeeded
        } else {
            PassengerState::Failed
        },
        None,
    )
    .unwrap();
    fake.set_outcome(
        passenger,
        PassengerOutcome {
            outcome: if ok {
                OutcomeKind::Succeeded
            } else {
                OutcomeKind::CommandFailed
            },
            command_exit_code: Some(exit_code),
            error_code: None,
            message: None,
            oom: OomEvidence::default(),
        },
    )
    .unwrap();
}

async fn two_queued(fake: &FakeClient, root: &std::path::Path) -> (TicketId, TicketId) {
    let config = config(root);
    let mut ids = Vec::new();
    for key in ["one", "two"] {
        let mut args = run_args(root);
        args.idempotency_key = Some(key.into());
        let code = run_with(Action::Submit(args), &config, fake, false, root).await;
        assert_eq!(code, 0);
    }
    for passenger in fake.list(&ListQuery::default()).await.unwrap().passengers {
        ids.push(passenger.id);
    }
    ids.sort_by_key(|id| id.to_string());
    (ids[0], ids[1])
}

fn waiting(passengers: Vec<TicketId>, any: bool, all: bool, timeout: &str) -> Action {
    Action::Wait {
        passengers,
        any,
        all,
        timeout: Some(timeout.into()),
    }
}

#[tokio::test(start_paused = true)]
async fn j598_wait_any_exits_with_the_status_of_the_first_passenger_that_settled() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let config = config(dir.path());
    let fake = FakeClient::new(config.clone());
    let (one, two) = two_queued(&fake, dir.path()).await;
    settle(&fake, two, 3);
    let code = run_with(
        waiting(vec![one, two], true, false, "30s"),
        &config,
        &fake,
        false,
        dir.path(),
    )
    .await;
    assert_eq!(code, 3);
}

#[tokio::test(start_paused = true)]
async fn j598_wait_all_ends_with_the_first_failure_once_every_passenger_has_settled() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let config = config(dir.path());
    let fake = FakeClient::new(config.clone());
    let (one, two) = two_queued(&fake, dir.path()).await;
    settle(&fake, one, 0);
    let early = run_with(
        waiting(vec![one, two], false, true, "5s"),
        &config,
        &fake,
        false,
        dir.path(),
    )
    .await;
    assert_eq!(early, exit::WAIT_EXPIRED);
    settle(&fake, two, 4);
    let late = run_with(
        waiting(vec![one, two], false, true, "5s"),
        &config,
        &fake,
        false,
        dir.path(),
    )
    .await;
    assert_eq!(late, 4);
}

#[test]
fn j598_wait_takes_several_passengers_and_any_or_all_but_not_both() {
    let one = TicketId::new().to_string();
    let two = TicketId::new().to_string();
    let (one, two) = (one.as_str(), two.as_str());
    let parse = |args: &[&str]| {
        DepotCli::try_parse_from(["depot", "wait"].iter().chain(args.iter()).copied())
    };
    assert!(parse(&["--any", one, two]).is_ok());
    assert!(parse(&["--all", one, two]).is_ok());
    assert!(parse(&[one]).is_ok());
    assert!(parse(&["--any", "--all", one, two]).is_err());
    assert!(parse(&["--any"]).is_err());
}
