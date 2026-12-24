#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{service_name, Backend, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{AttemptId, JobId, JobRequest, ResourceRequest};
use docker_api::{node, service, task, Api, Shared};
use serde_json::json;

const GIB: u64 = 1 << 30;
const ENGINE: &str = "[pool]\nnode_engines = { w1 = \"tcp://127.0.0.1:1\" }\n";

struct Pool {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool(worker_url: Option<&str>, nodes: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 16_000_000_000,
            memory_bytes: 32 * GIB,
        },
    );
    let mut config = DepotConfig::parse(nodes).unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.worker_url = worker_url.map(str::to_string);
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        _dir: dir,
        backend,
        coordinator,
    }
}

async fn handed_over(pool: &Pool) -> ServiceSpec {
    let request: JobRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    let job = pool.coordinator.submit(&who, &request).unwrap().job_id;
    pool.coordinator.reconcile().await.unwrap();
    pool.coordinator.reconcile().await.unwrap();
    pool.backend
        .spec(&service_name("local", job, 1))
        .expect("the job was handed over")
}

#[tokio::test]
async fn a_runner_job_gets_its_own_work_volume_at_work() {
    let pool = pool(Some("https://coordinator.local:8787"), ENGINE);
    let spec = handed_over(&pool).await;
    let work: Vec<_> = spec.caches.iter().filter(|m| m.target == "/work").collect();
    assert_eq!(work.len(), 1, "{:?}", spec.caches);
    assert_eq!(work[0].volume, format!("depot-work-{}", spec.attempt_id));
    assert_eq!(spec.env["DEPOT_WORK_DIR"], "/work");
}

#[tokio::test]
async fn a_runner_pool_that_cannot_reach_the_node_engine_creates_no_work_volume() {
    let pool = pool(Some("https://coordinator.local:8787"), "");
    let spec = handed_over(&pool).await;
    assert!(spec.caches.iter().all(|m| m.target != "/work"), "{:?}", spec.caches);
    assert!(!spec.env.contains_key("DEPOT_WORK_DIR"));
    assert!(!spec.env.contains_key("DEPOT_WORK_OWNED"));
}

#[tokio::test]
async fn a_node_the_clean_up_can_reach_gets_a_work_volume_without_node_engines() {
    use busfactory_depot::cleanup::{Janitor, Policy};
    let pool = pool(Some("https://coordinator.local:8787"), "");
    let nodes = busfactory_depot::cleanup_docker::connect(
        &std::collections::BTreeMap::from([("w1".to_string(), "tcp://127.0.0.1:1".to_string())]),
        "local",
    )
    .unwrap();
    pool.coordinator.set_janitor(Janitor {
        nodes,
        policy: Policy { approved: Vec::new(), keep_last: 0, pool_repos: Vec::new() },
    });
    let spec = handed_over(&pool).await;
    assert_eq!(spec.caches.iter().filter(|m| m.target == "/work").count(), 1);
}

#[tokio::test]
async fn a_pool_without_runners_gets_no_work_volume() {
    let pool = pool(None, "");
    let spec = handed_over(&pool).await;
    assert!(spec.caches.iter().all(|m| m.target != "/work"), "{:?}", spec.caches);
    assert!(!spec.env.contains_key("DEPOT_WORK_DIR"));
}

#[tokio::test]
async fn the_node_the_job_lands_on_decides_how_the_work_volume_is_made() {
    let nodes = format!("[nodes.w1]\nwork_volume = {{ type = \"ext4\", device = \"/dev/sdc1\" }}\n{ENGINE}");
    let pool = pool(Some("https://coordinator.local:8787"), &nodes);
    let spec = handed_over(&pool).await;
    let work = spec.caches.iter().find(|m| m.target == "/work").expect("a work volume");
    let options = serde_json::to_value(work).unwrap();
    assert_eq!(options["options"]["device"], "/dev/sdc1", "{options}");
    assert_eq!(options["options"]["type"], "ext4");
}

#[tokio::test]
async fn a_node_with_no_declaration_gets_a_plain_volume() {
    let nodes = format!("[nodes.other]\ndisk = \"1GiB\"\n{ENGINE}");
    let pool = pool(Some("https://coordinator.local:8787"), &nodes);
    let spec = handed_over(&pool).await;
    let work = spec.caches.iter().find(|m| m.target == "/work").expect("a work volume");
    assert!(serde_json::to_value(work).unwrap()["options"].is_null());
}

fn work_spec(attempt: AttemptId) -> ServiceSpec {
    let mount = json!({
        "volume": format!("depot-work-{attempt}"),
        "target": "/work",
        "options": {"type": "tmpfs", "device": "tmpfs", "o": "size=2g"},
    });
    ServiceSpec {
        pool: "local".into(),
        job_id: JobId::new(),
        attempt_id: attempt,
        attempt_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["depot-runner".into()],
        env: Default::default(),
        resources: ResourceRequest { nano_cpus: 1_000_000_000, memory_bytes: GIB },
        reserve_memory_bytes: None,
        binds: Vec::new(),
        pids_limit: 64,
        platform: Default::default(),
        constraints: Vec::new(),
        secrets: Vec::new(),
        gpus: 0,
        caches: vec![serde_json::from_value(mount).unwrap()],
    }
}

#[tokio::test]
async fn swarm_makes_the_work_volume_with_the_nodes_local_driver_options() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    let attempt = AttemptId::new();
    backend.create(&work_spec(attempt)).await.unwrap();
    let sent = api.lock().unwrap().created.remove(0);
    let mount = &sent["TaskTemplate"]["ContainerSpec"]["Mounts"][0];
    assert_eq!(mount["Source"], format!("depot-work-{attempt}"));
    assert_eq!(mount["Target"], "/work");
    let driver = &mount["VolumeOptions"]["DriverConfig"];
    assert_eq!(driver["Name"], "local");
    assert_eq!(driver["Options"]["o"], "size=2g");
    assert_eq!(driver["Options"]["type"], "tmpfs");
    assert_eq!(mount["VolumeOptions"]["Labels"]["depot.work"], "true");
    assert!(mount["VolumeOptions"]["Labels"]["depot.cache"].is_null());
}

#[tokio::test]
async fn removing_the_service_removes_its_work_volume_from_the_node() {
    let attempt = AttemptId::new();
    let name = "depot-local-job-1";
    let live = service(
        name,
        json!({"depot.managed": "true", "depot.pool": "local", "depot.attempt": attempt.to_string()}),
    );
    let mut finished = task(&live, "complete", "n1", "");
    finished["DesiredState"] = json!("shutdown");
    let engine: Shared = Arc::new(Mutex::new(Api::default()));
    let engine_address = docker_api::serve(engine.clone()).await;
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        services: vec![live],
        tasks: vec![finished],
        ..Api::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_node_engines([("n1".to_string(), engine_address)]);
    backend.remove(name).await.unwrap();
    assert_eq!(
        engine.lock().unwrap().removed_volumes,
        [format!("depot-work-{attempt}")]
    );
}
