//! #419: reliability and abuse tests for depot.
//!
//! Two pieces of harness: [`chaos::Chaos`] breaks a backend on request, and [`invariants::History`]
//! judges what clients saw. This file proves both against the fakes, so a quiet run elsewhere means
//! something, and holds the fleet the other modules share: a real coordinator and journal over the
//! fake backend. `crash` kills it at every side effect, `outage` takes the manager, a bus or the
//! status away, `security` attacks the HTTP API. The same things against a real Swarm and the real
//! binary are `tools/depot-lab/reliability-419.sh` and `tools/depot-lab/crash-419.sh`.

mod chaos;
mod crash;
mod invariants;
mod outage;
mod security;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::{ListQuery, MAX_LIST_LIMIT};
use busfactory_depot_core::bus::Platform;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::driver::{service_name, Driver, DriverErrorKind, Launch, TaskState};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    Availability, BusInfo, PassengerRequest, PassengerState, PassengerStatus, ResourceRequest,
    TicketId, TripId,
};

use chaos::{Call, Chaos};
use invariants::History;

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn bus(id: &str, total: ResourceRequest) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform::default(),
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
        host: None,
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        disk_note: None,
        disk_cache_bytes: None,
        load: None,
    }
}

fn request(key: &str) -> PassengerRequest {
    DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["true".into()],
            cpu: Some("1".into()),
            memory: Some("1GiB".into()),
            idempotency_key: Some(key.into()),
            ..PassengerSpec::default()
        })
        .unwrap()
}

fn service() -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: format!("registry.local/passenger@sha256:{}", "0".repeat(64)),
        command: vec!["true".into()],
        env: Default::default(),
        resources: size(1, 1),
        pids_limit: 64,
        platform: Platform::default(),
        bus: None,
        manifest: None,
        blobs: None,
        deadline_ms: None,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    }
}

/// A fake fleet of one 2 CPU bus, behind the fault injector.
fn backend() -> (Arc<FakeDriver>, Chaos) {
    let fake = Arc::new(FakeDriver::new(Arc::new(FakeClock::at(0))));
    fake.add_bus("a", size(2, 8));
    let chaos = Chaos::new(fake.clone());
    (fake, chaos)
}

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

/// A coordinator and its journal over a fake fleet.
struct Fleet {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    fake: Arc<FakeDriver>,
    chaos: Arc<Chaos>,
    coordinator: Arc<Coordinator>,
}

fn open(config: DepotConfig, chaos: &Arc<Chaos>, clock: &Arc<FakeClock>) -> Arc<Coordinator> {
    Coordinator::open(config, None, chaos.clone(), clock.clone()).unwrap()
}

fn fleet_with(buses: &[(&str, ResourceRequest)], change: impl FnOnce(&mut DepotConfig)) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let fake = Arc::new(FakeDriver::new(clock.clone()));
    for (id, total) in buses {
        fake.add_bus(id, *total);
    }
    let chaos = Arc::new(Chaos::new(fake.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    change(&mut config);
    let coordinator = open(config, &chaos, &clock);
    Fleet {
        dir,
        clock,
        fake,
        chaos,
        coordinator,
    }
}

fn fleet() -> Fleet {
    fleet_with(&[("a", size(2, 8))], |_| {})
}

impl Fleet {
    fn submit(&self, key: &str) -> TicketId {
        self.coordinator
            .submit(&operator(), &request(key))
            .unwrap()
            .ticket_id
    }

    fn status(&self, passenger: TicketId) -> PassengerStatus {
        self.coordinator.status(&operator(), passenger).unwrap()
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.status(passenger).state
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, self.status(passenger).trip.number)
    }

    async fn tick(&self, times: usize) {
        for _ in 0..times {
            // An injected failure comes back as an error; the next pass is what matters.
            let _ = self.coordinator.reconcile().await;
        }
    }

    async fn look(&self, history: &mut History) {
        let query = ListQuery {
            limit: Some(MAX_LIST_LIMIT),
            ..ListQuery::default()
        };
        let passengers = self
            .coordinator
            .list(&operator(), &query)
            .unwrap()
            .passengers;
        history.observe(&passengers, &self.coordinator.buses().await.buses);
    }

    /// A new coordinator on the same state and the same fleet, as after a kill.
    fn restart(self) -> Fleet {
        let config = (*self.coordinator.config()).clone();
        self.chaos.hang_at(None);
        drop(self.coordinator);
        let coordinator = open(config, &self.chaos, &self.clock);
        Fleet {
            coordinator,
            ..self
        }
    }

    /// Serves the API on loopback for three principals and returns where.
    async fn serve(&self) -> SocketAddr {
        let tokens = self.dir.path().join("tokens.json");
        let entries: Vec<_> = ["alice", "bob", "op"]
            .iter()
            .map(|who| {
                serde_json::json!({"principal": who, "token": token(who), "operator": *who == "op"})
            })
            .collect();
        std::fs::write(
            &tokens,
            serde_json::json!({ "tokens": entries }).to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&tokens, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let tokens = Tokens::load(&tokens).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(server::serve(
            self.coordinator.clone(),
            tokens,
            listener,
            std::future::pending(),
        ));
        address
    }

    fn client(&self, address: SocketAddr, who: &str) -> HttpClient {
        let file = self.dir.path().join(format!("{who}.token"));
        std::fs::write(&file, token(who)).unwrap();
        let mut config = DepotConfig::default();
        config.client.url = format!("http://{address}");
        config.client.token_file = Some(file);
        HttpClient::connect(&config).unwrap()
    }
}

/// The test token of a principal.
fn token(who: &str) -> String {
    format!("{who}-token-0123456789abcdef")
}

/// Twenty clients at once against a coordinator whose fleet holds six of the passengers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_requests_queue_and_complete_within_seat_reservations() {
    let fleet = fleet_with(&[("a", size(2, 8)), ("b", size(4, 8))], |_| {});
    let address = fleet.serve().await;
    let client = Arc::new(fleet.client(address, "op"));
    let mut submits = tokio::task::JoinSet::new();
    for i in 0..20 {
        let client = client.clone();
        submits.spawn(async move { client.submit(&request(&format!("k{i}"))).await });
    }
    let ids: BTreeSet<TicketId> = submits
        .join_all()
        .await
        .into_iter()
        .map(|r| r.unwrap().ticket_id)
        .collect();
    assert_eq!(ids.len(), 20);

    let mut history = History::default();
    for _round in 0..40 {
        fleet.tick(2).await;
        history.sample(client.as_ref()).await.unwrap();
        if history.latest().all(|j| j.state.is_settled()) {
            break;
        }
        for service in fleet.fake.list_owned().await.unwrap() {
            if service.task == TaskState::Running {
                fleet.fake.finish(&service.name, 0);
            }
        }
    }
    assert_eq!(history.violations, BTreeSet::new());
    assert_eq!(history.peak_running, 6);
    assert_eq!(history.latest().count(), 20);
    assert!(history
        .latest()
        .all(|j| j.state == PassengerState::Succeeded));
    assert_eq!(fleet.fake.creates(), 20);
    assert!(fleet.fake.list_owned().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_key_sent_twenty_times_at_once_over_http_is_one_passenger() {
    let fleet = fleet();
    let address = fleet.serve().await;
    let client = Arc::new(fleet.client(address, "alice"));
    let wanted = request("same");
    let mut submits = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (client, wanted) = (client.clone(), wanted.clone());
        submits.spawn(async move { client.submit(&wanted).await.unwrap() });
    }
    let answers = submits.join_all().await;
    let ids: BTreeSet<TicketId> = answers.iter().map(|a| a.ticket_id).collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(answers.iter().filter(|a| !a.deduplicated).count(), 1);
}

#[tokio::test]
async fn a_lost_create_answer_leaves_one_service_to_adopt() {
    let (fake, chaos) = backend();
    let spec = service();
    chaos.lose_next_create();
    let lost = chaos.launch(&spec).await.unwrap_err();
    assert_eq!(lost.kind, DriverErrorKind::Ambiguous);
    assert!(chaos.inspect(&spec.name()).await.unwrap().is_some());
    let again = chaos.launch(&spec).await.unwrap_err();
    assert_eq!(again.kind, DriverErrorKind::AlreadyExists);
    assert_eq!(chaos.journal(), vec![Call::Created(spec.name())]);
    assert_eq!(fake.creates(), 1);
}

#[tokio::test]
async fn an_outage_refuses_every_call_and_changes_nothing() {
    let (fake, chaos) = backend();
    let spec = service();
    let name = spec.name();
    chaos.launch(&spec).await.unwrap();
    chaos.set_down(true);
    let kinds = [
        chaos.health().await.unwrap_err().kind,
        chaos.buses().await.unwrap_err().kind,
        chaos.launch(&service()).await.unwrap_err().kind,
        chaos.inspect(&name).await.unwrap_err().kind,
        chaos.list_owned().await.unwrap_err().kind,
        chaos.output(&name, 0, 1024).await.unwrap_err().kind,
        chaos.stop(&name).await.unwrap_err().kind,
    ];
    assert_eq!(kinds, [DriverErrorKind::Unavailable; 7]);
    assert!(fake.inspect(&name).await.unwrap().is_some());
    assert_eq!(fake.creates(), 1);
    chaos.set_down(false);
    chaos.stop(&name).await.unwrap();
    assert_eq!(
        chaos.journal(),
        vec![Call::Created(name.clone()), Call::Removed(name)]
    );
}

#[tokio::test]
async fn stale_status_keeps_the_last_look_until_it_clears() {
    let (fake, chaos) = backend();
    let spec = service();
    let name = spec.name();
    chaos.launch(&spec).await.unwrap();
    let task = || async { chaos.inspect(&name).await.unwrap().unwrap().task };
    assert_eq!(task().await, TaskState::Running);
    chaos.set_stale(true);
    fake.finish(&name, 0);
    assert_eq!(task().await, TaskState::Running);
    assert_eq!(
        chaos.list_owned().await.unwrap()[0].task,
        TaskState::Running
    );
    chaos.set_stale(false);
    assert_eq!(task().await, TaskState::Complete);
}

/// Each way of lying has to be caught, or a quiet run proves nothing.
#[tokio::test]
async fn the_checks_catch_each_kind_of_lie() {
    let client = FakeClient::default();
    let id = client.submit(&request("one")).await.unwrap().ticket_id;
    client
        .set_state(id, PassengerState::Submitted, None)
        .unwrap();
    client.set_bus(id, "a").unwrap();
    client.set_state(id, PassengerState::Running, None).unwrap();
    let running = client.status(id).await.unwrap();
    let roomy = [bus("a", size(1, 1))];

    let said = |change: &dyn Fn(&mut Vec<busfactory_depot_core::PassengerStatus>),
                buses: &[BusInfo]| {
        let mut history = History::default();
        history.observe(std::slice::from_ref(&running), &roomy);
        assert!(history.violations.is_empty());
        let mut next = vec![running.clone()];
        change(&mut next);
        history.observe(&next, buses);
        history
            .violations
            .into_iter()
            .collect::<Vec<_>>()
            .join("; ")
    };
    let unchanged = said(&|_| {}, &roomy);
    assert_eq!(unchanged, "");
    assert!(said(&|j| j.clear(), &roomy).contains("disappeared"));
    assert!(said(&|j| j[0].state = PassengerState::Queued, &roomy).contains("running to queued"));
    assert!(said(&|j| j[0].trip.number = 2, &roomy).contains("without a retry"));
    assert!(said(&|j| j[0].trip.id = TripId::new(), &roomy).contains("was replaced"));
    assert!(said(&|j| j[0].state = PassengerState::Succeeded, &roomy).contains("without an exit 0"));
    assert!(said(&|_| {}, &[bus("a", size(0, 1))]).contains("past its capacity"));
    let mut over = bus("b", size(1, 1));
    over.reserved = Some(size(2, 1));
    assert!(said(&|_| {}, &[over]).contains("past its capacity"));

    // A terminal state is final, and a retry that was asked for is not a duplicate.
    let mut history = History::default();
    let mut done = running.clone();
    done.state = PassengerState::Failed;
    history.observe(std::slice::from_ref(&done), &[]);
    let mut again = done.clone();
    again.trip.number = 2;
    again.state = PassengerState::Queued;
    history.retried(id);
    history.observe(std::slice::from_ref(&again), &[]);
    assert!(history.violations.is_empty(), "{:?}", history.violations);
    again.state = PassengerState::Cancelled;
    history.observe(std::slice::from_ref(&again), &[]);
    again.state = PassengerState::Running;
    history.observe(std::slice::from_ref(&again), &[]);
    assert_eq!(history.violations.len(), 1, "{:?}", history.violations);
}
