//! #417: the real runner against the real coordinator over HTTP, on a fake fleet. The test plays the
//! engine: it starts the runner with what the service spec says, then ends the task with the
//! runner's exit code.
#![cfg(unix)]

use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::client::{download_parcel, HttpClient};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::luggage::{pack, PackOptions};
use busfactory_depot_core::{
    ErrorCode, PassengerRequest, PassengerState, PassengerStatus, ResourceRequest, TicketId,
};
use tempfile::TempDir;

struct Fleet {
    dir: TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
    client: HttpClient,
}

fn operator() -> Principal {
    Principal {
        name: "local".into(),
        operator: true,
    }
}

async fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(busfactory_depot_core::clock::FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 << 30,
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some(url.clone());
    config.limits.max_parcels_per_passenger = "1MiB".into();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.url = url;
    config.client.token_file = Some(config.server.state_dir.join("client.token"));
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), Arc::new(SystemClock)).unwrap();
    let tokens = Tokens::load_or_create(&config.server.state_dir).unwrap();
    tokio::spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    Fleet {
        client: HttpClient::connect(&config).unwrap(),
        dir,
        backend,
        coordinator,
    }
}

impl Fleet {
    /// Runs one passenger through the real runner and returns how it settled.
    async fn run(&self, request: serde_json::Value) -> (TicketId, PassengerStatus) {
        let request: PassengerRequest = serde_json::from_value(request).unwrap();
        let passenger = self.client.submit(&request).await.unwrap().ticket_id;
        self.coordinator.reconcile().await.unwrap();
        let name = service_name("local", passenger, 1);
        let spec = self.backend.spec(&name).expect("a service");
        let run = self.dir.path().join(passenger.to_string());
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("token"), spec.secrets[0].data.as_ref().unwrap()).unwrap();
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_depot-runner"))
            .envs(&spec.env)
            .env("DEPOT_TOKEN_FILE", run.join("token"))
            .env("DEPOT_CA_FILE", run.join("no-ca"))
            .env("DEPOT_WORK_DIR", run.join("work"))
            .env("DEPOT_MEMORY_EVENTS", run.join("memory.events"))
            .output()
            .await
            .unwrap();
        self.backend.finish(&name, output.status.code().unwrap());
        self.coordinator.reconcile().await.unwrap();
        (
            passenger,
            self.coordinator.status(&operator(), passenger).unwrap(),
        )
    }
}

fn request(key: &str, script: &str, parcels: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "argv": ["sh", "-c", script],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 60,
        "idempotency_key": key,
        "parcels": parcels,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn source_goes_up_output_and_parcels_come_back() {
    let fleet = fleet().await;
    let tree = fleet.dir.path().join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("input"), "from the worktree\n").unwrap();
    let archive = fleet.dir.path().join("a.tar.zst");
    let packed = pack(
        &tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
            no_git: false,
        },
    )
    .unwrap();
    let digest = fleet
        .client
        .stage(&packed.manifest, &archive)
        .await
        .unwrap()
        .digest;
    // A link out of the tree matches the pattern and must not be picked up.
    let mut wanted = request(
        "a",
        "cat input; echo oops >&2; mkdir -p out/deep; cp input out/deep/copy; \
         ln -s /etc/hostname out/leak",
        serde_json::json!([{"glob": "out/**", "required": true}]),
    );
    wanted["luggage"] = digest.into();
    let (passenger, status) = fleet.run(wanted).await;
    assert_eq!(
        status.state,
        PassengerState::Succeeded,
        "{:?}",
        status.trip.outcome
    );
    let logs = fleet.client.logs(passenger, 0, 65536).await.unwrap();
    assert!(logs.eof && !logs.truncated);
    let text: String = logs.chunks.iter().map(|c| c.data.as_str()).collect();
    assert!(text.contains("from the worktree") && text.contains("oops"));
    let listed = fleet.client.parcels(passenger).await.unwrap().parcels;
    assert_eq!(
        listed.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["out/deep/copy"]
    );
    let got = download_parcel(
        &fleet.client,
        passenger,
        &listed[0],
        &fleet.dir.path().join("got"),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(got).unwrap(), "from the worktree\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_keep_their_exit_code_and_a_missing_or_oversized_parcel_is_not_success() {
    let fleet = fleet().await;
    let required = serde_json::json!([{"glob": "result", "required": true}]);

    let (passenger, status) = fleet
        .run(request(
            "fail",
            "echo partial > result; exit 5",
            required.clone(),
        ))
        .await;
    assert_eq!(status.state, PassengerState::Failed);
    assert_eq!(status.trip.outcome.unwrap().command_exit_code, Some(5));
    // Collected even though the command failed.
    assert_eq!(
        fleet.client.parcels(passenger).await.unwrap().parcels.len(),
        1
    );

    let (_, status) = fleet.run(request("none", "true", required.clone())).await;
    assert_eq!(status.state, PassengerState::Failed);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.command_exit_code, Some(0));
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));

    let (passenger, status) = fleet
        .run(request(
            "big",
            "head -c 2000000 /dev/zero > result",
            required,
        ))
        .await;
    assert_eq!(status.state, PassengerState::InfrastructureFailed);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));
    assert!(outcome.message.unwrap().contains("parcel limit"));
    assert!(fleet
        .client
        .parcels(passenger)
        .await
        .unwrap()
        .parcels
        .is_empty());
}
