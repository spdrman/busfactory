//! #417 on a real Swarm: the coordinator, the Swarm backend and the runner in the reference image
//! together. Logs, exit codes, artifacts, a cancel, a memory kill, and nothing left behind. Only
//! runs inside the depot lab (privileged dind), see `tools/depot-lab/logs-417.sh`.
#![cfg(unix)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bollard::{Docker, API_DEFAULT_VERSION};
use busfactory_depot::auth::Tokens;
use busfactory_depot::client::{download_artifact, HttpClient};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::snapshot::{pack, PackOptions};
use busfactory_depot_core::{ErrorCode, JobId, JobRequest, JobState, JobStatus, OomEvidence};

const PORT: u16 = 8443;
const DOCKER: &str = "tcp://127.0.0.1:2375";

fn request(key: &str, script: &str, memory_mib: u64) -> serde_json::Value {
    serde_json::json!({
        "argv": ["sh", "-c", script],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": memory_mib << 20},
        "execution_timeout_seconds": 300,
        "idempotency_key": key,
    })
}

async fn submit(client: &HttpClient, request: serde_json::Value) -> JobId {
    let request: JobRequest = serde_json::from_value(request).unwrap();
    client.submit(&request).await.unwrap().job_id
}

async fn settled(client: &HttpClient, job: JobId) -> JobStatus {
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        let wait = client.wait(job, 20_000).await.unwrap();
        if wait.terminal {
            println!(
                "--- {job}: {:?} {:?}",
                wait.job.state, wait.job.attempt.outcome
            );
            return wait.job;
        }
        assert!(Instant::now() < end, "{job} never settled: {:?}", wait.job);
    }
}

async fn output(client: &HttpClient, job: JobId) -> (String, bool) {
    let (mut cursor, mut text) = (0, String::new());
    loop {
        // Small pages, so the cursor does some work.
        let page = client.logs(job, cursor, 4096).await.unwrap();
        for chunk in &page.chunks {
            assert_eq!(chunk.seq, cursor + 1, "a gap");
            cursor = chunk.seq;
            text.push_str(&chunk.data);
        }
        if page.eof || page.chunks.is_empty() {
            return (text, page.truncated);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the depot Swarm lab: tools/depot-lab/logs-417.sh"]
async fn logs_results_and_artifacts_through_a_real_swarm() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let image = var("DEPOT_LAB_IMAGE");
    let host = var("DEPOT_LAB_HOST_IP");
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    // A throwaway CA, the coordinator's certificate and the config that uses them.
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca.self_signed(&ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec![host.clone()])
        .unwrap()
        .signed_by(&key, &ca, &ca_key)
        .unwrap();
    std::fs::write(path("ca.pem"), ca.pem()).unwrap();
    std::fs::write(path("cert.pem"), leaf.pem()).unwrap();
    std::fs::write(path("key.pem"), key.serialize_pem()).unwrap();
    let mut config = DepotConfig::default();
    config.pool.name = "lab417".into();
    config.server.listen = format!("0.0.0.0:{PORT}");
    config.server.state_dir = path("state");
    config.server.tls_cert = Some(path("cert.pem"));
    config.server.tls_key = Some(path("key.pem"));
    config.server.worker_url = Some(format!("https://{host}:{PORT}"));
    config.server.worker_ca = Some(path("ca.pem"));
    config.client.url = format!("https://{host}:{PORT}");
    config.client.ca_file = Some(path("ca.pem"));
    config.client.token_file = Some(path("state/client.token"));
    config.images.insert(
        "rust".into(),
        Image {
            reference: image,
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let backend = SwarmBackend::new(
        Some(DOCKER.into()),
        &config.pool.name,
        &config.pool.node_label,
    );
    let coordinator = Coordinator::open(
        config.clone(),
        None,
        Arc::new(backend),
        Arc::new(SystemClock),
    )
    .unwrap();
    let tokens = Tokens::load_or_create(&config.server.state_dir).unwrap();
    let listener = tokio::net::TcpListener::bind(&config.server.listen)
        .await
        .unwrap();
    tokio::spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let running = coordinator.clone();
    tokio::spawn(async move { running.run().await });
    let client = HttpClient::connect(&config).unwrap();

    // Output, a snapshot in and an artifact out.
    let tree = path("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("input"), "uncommitted\n").unwrap();
    let packed = pack(
        &tree,
        &path("a.tar.zst"),
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
        },
    )
    .unwrap();
    let digest = client
        .stage(&packed.manifest, &path("a.tar.zst"))
        .await
        .unwrap()
        .digest;
    let mut wanted = request(
        "ok",
        "cat input; seq 1 2000; echo warn >&2; mkdir out; head -c 3000000 /dev/urandom > out/blob",
        512,
    );
    wanted["snapshot"] = digest.into();
    wanted["artifacts"] = serde_json::json!([{"glob": "out/*", "required": true}]);
    let job = submit(&client, wanted).await;
    assert_eq!(settled(&client, job).await.state, JobState::Succeeded);
    let (text, truncated) = output(&client, job).await;
    assert!(!truncated);
    assert!(text.contains("uncommitted") && text.contains("warn") && text.contains("\n2000\n"));
    let listed = client.artifacts(job).await.unwrap().artifacts;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].size, 3_000_000);
    download_artifact(&client, job, &listed[0], &path("got"))
        .await
        .unwrap();

    // A failing command keeps its exit code; a missing required artifact is not success.
    let job = submit(&client, request("seven", "exit 7", 512)).await;
    let status = settled(&client, job).await;
    assert_eq!(status.state, JobState::Failed);
    assert_eq!(status.attempt.outcome.unwrap().command_exit_code, Some(7));
    let mut wanted = request("missing", "true", 512);
    wanted["artifacts"] = serde_json::json!([{"glob": "nothing", "required": true}]);
    let job = submit(&client, wanted).await;
    let outcome = settled(&client, job).await.attempt.outcome.unwrap();
    assert_eq!(outcome.error_code, Some(ErrorCode::ArtifactMissing));
    assert_eq!(outcome.command_exit_code, Some(0));

    // A real memory kill leaves evidence.
    let hog = "x=$(head -c 400000000 /dev/zero | tr '\\0' a); echo ${#x}";
    let job = submit(&client, request("oom", hog, 96)).await;
    let outcome = settled(&client, job).await.attempt.outcome.unwrap();
    assert_ne!(outcome.oom, OomEvidence::None, "{outcome:?}");

    // A cancel keeps what was printed before it.
    let job = submit(&client, request("cancel", "echo started; sleep 200", 512)).await;
    let end = Instant::now() + Duration::from_secs(300);
    while !output(&client, job).await.0.contains("started") {
        assert!(Instant::now() < end, "no live output");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    client.cancel(job).await.unwrap();
    assert_eq!(settled(&client, job).await.state, JobState::Cancelled);
    assert!(output(&client, job).await.0.contains("started"));

    // No service and no job secret is left.
    let docker = Docker::connect_with_http(DOCKER, 60, API_DEFAULT_VERSION)
        .unwrap()
        .negotiate_version()
        .await
        .unwrap();
    let ours = |labels: Option<&HashMap<String, String>>| {
        labels.and_then(|l| l.get("depot.pool")).map(String::as_str) == Some("lab417")
    };
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let services = docker.list_services(None).await.unwrap();
        let secrets = docker.list_secrets(None).await.unwrap();
        let services = services
            .iter()
            .filter(|s| ours(s.spec.as_ref().and_then(|s| s.labels.as_ref())))
            .count();
        let secrets = secrets
            .iter()
            .filter(|s| ours(s.spec.as_ref().and_then(|s| s.labels.as_ref())))
            .count();
        if (services, secrets) == (0, 0) {
            break;
        }
        assert!(
            Instant::now() < end,
            "{services} services, {secrets} secrets left"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
