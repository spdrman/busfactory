use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::service_name;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image, JobSpec};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{
    Arch, Availability, JobId, JobState, Platform, ResourceRequest, WorkerInfo,
};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn worker(id: &str, arch: Arch, total: ResourceRequest) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        host: None,
        availability_reason: None,
        disk: None,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    config: DevqConfig,
    coordinator: Arc<Coordinator>,
}

fn pool(pool_table: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker_info(worker("amd-big", Arch::Amd64, size(8, 16)));
    backend.add_worker_info(worker("amd-small", Arch::Amd64, size(2, 4)));
    backend.add_worker_info(worker("arm-mid", Arch::Arm64, size(4, 8)));
    let mut config = DevqConfig::parse(&format!(
        "[pool]\nnode_engines = {{ amd-big = \"tcp://127.0.0.1:1\", amd-small = \"tcp://127.0.0.1:1\", arm-mid = \"tcp://127.0.0.1:1\" }}\n{pool_table}"
    ))
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.worker_url = Some("https://coordinator.local:8787".into());
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    coordinator.report_load(
        "amd-big",
        NodeLoad {
            cpu_pct: 4,
            io_pct: 10,
            memory_pct: 1,
            load1_x100: 100,
            cpu_busy_pct: None,
        },
    );
    Pool {
        _dir: dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % below
    }
}

fn job_spec(key: &str, cpus: u64, image: &str, cache: Option<&str>) -> JobSpec {
    JobSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some(cpus.to_string()),
        memory: Some(format!("{cpus}GiB")),
        image: Some(image.into()),
        idempotency_key: Some(key.into()),
        cache_key: cache.map(Into::into),
        ..JobSpec::default()
    }
}

async fn trace_of(pool_table: &str) -> String {
    let pool = pool(pool_table);
    let mut dice = Lcg(747);
    let mut jobs: Vec<(JobId, String)> = Vec::new();
    let mut placed: Vec<Option<String>> = Vec::new();
    let mut running: Vec<usize> = Vec::new();
    for wave in 0..8 {
        for n in 0..5 {
            let key = format!("job-{wave}-{n}");
            let cpus = 1 + dice.next(3);
            let request = match dice.next(4) {
                0 => pool
                    .config
                    .any_arch(job_spec(&key, 1, "rust", None))
                    .unwrap(),
                1 => pool
                    .config
                    .request(job_spec(&key, 2, "rust", None))
                    .unwrap(),
                2 => pool
                    .config
                    .request(job_spec(&key, 1, "rust-arm64", None))
                    .unwrap(),
                _ => pool
                    .config
                    .any_arch(job_spec(
                        &key,
                        cpus,
                        "rust",
                        Some(&format!("cache-{}", dice.next(3))),
                    ))
                    .unwrap(),
            };
            let id = pool.coordinator.submit(&alice(), &request).unwrap().job_id;
            jobs.push((id, key));
            placed.push(None);
        }
        for _ in 0..3 {
            pool.coordinator.reconcile().await.unwrap();
        }
        for (i, (id, _)) in jobs.iter().enumerate() {
            let status = pool.coordinator.status(&alice(), *id).unwrap();
            if placed[i].is_none() && status.state != JobState::Queued {
                placed[i] = Some(format!(
                    "{}@{}",
                    status.attempt.worker_id.unwrap_or_default(),
                    wave
                ));
                running.push(i);
            }
        }
        let mut still = Vec::new();
        for i in running.drain(..) {
            if dice.next(2) == 0 {
                pool.backend.finish(&service_name("local", jobs[i].0, 1), 0);
            } else {
                still.push(i);
            }
        }
        running = still;
        pool.clock.advance(1_000 * dice.next(90));
        for _ in 0..3 {
            pool.coordinator.reconcile().await.unwrap();
        }
    }
    jobs.iter()
        .zip(&placed)
        .map(|((_, key), at)| format!("{key}={}", at.as_deref().unwrap_or("queued")))
        .collect::<Vec<_>>()
        .join(" ")
}

const BEFORE_747: &str = "job-0-0=arm-mid@0 job-0-1=arm-mid@0 job-0-2=amd-big@0 job-0-3=amd-small@0 job-0-4=arm-mid@0 job-1-0=amd-big@2 job-1-1=amd-big@2 job-1-2=arm-mid@1 job-1-3=arm-mid@1 job-1-4=amd-big@2 job-2-0=amd-big@2 job-2-1=arm-mid@2 job-2-2=arm-mid@2 job-2-3=amd-big@3 job-2-4=amd-big@3 job-3-0=amd-small@3 job-3-1=amd-big@6 job-3-2=amd-small@4 job-3-3=arm-mid@3 job-3-4=arm-mid@4 job-4-0=arm-mid@4 job-4-1=amd-big@4 job-4-2=arm-mid@4 job-4-3=amd-small@5 job-4-4=amd-big@5 job-5-0=amd-big@7 job-5-1=arm-mid@5 job-5-2=amd-big@5 job-5-3=queued job-5-4=amd-small@5 job-6-0=queued job-6-1=queued job-6-2=arm-mid@6 job-6-3=arm-mid@6 job-6-4=queued job-7-0=queued job-7-1=queued job-7-2=queued job-7-3=queued job-7-4=amd-small@7";

#[tokio::test]
async fn the_default_router_places_every_job_as_the_rule_before_747_did() {
    assert_eq!(trace_of("").await, BEFORE_747);
}

#[tokio::test]
async fn naming_the_room_router_places_every_job_the_same_747() {
    assert_eq!(trace_of("router = \"room\"\n").await, BEFORE_747);
}
