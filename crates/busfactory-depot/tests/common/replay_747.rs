use busfactory_depot_core::clock::Clock;
use busfactory_depot_core::config::JobSpec;
use busfactory_depot_core::worker::NodeLoad;
use busfactory_depot_core::{Arch, JobId, JobState};

use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{Availability, JobRequest, Platform, ResourceRequest, WorkerInfo};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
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
    config: DepotConfig,
    coordinator: Arc<Coordinator>,
}

fn pool(table: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::parse(&format!("[pool]\n{table}")).unwrap();
    config.server.state_dir = dir.path().join("state");
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool {
        _dir: dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

impl Pool {
    fn node(&self, id: &str, arch: Arch, total: ResourceRequest) {
        self.backend.add_worker_info(worker(id, arch, total));
    }

    fn send(&self, request: &JobRequest) -> JobId {
        let alice = Principal {
            name: "alice".into(),
            operator: false,
        };
        self.coordinator.submit(&alice, request).unwrap().job_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn status(&self, job: JobId) -> busfactory_depot_core::JobStatus {
        let alice = Principal {
            name: "alice".into(),
            operator: false,
        };
        self.coordinator.status(&alice, job).unwrap()
    }

    fn end(&self, job: JobId) {
        self.backend.finish(&service_name("local", job, 1), 0);
    }
}

const ARM_RUN_PERMILLE: u64 = 1300;

pub struct Row {
    pub submit_ms: u64,
    pub run_ms: u64,
    pub cpu: u64,
    pub mem_mib: u64,
    pub arch: Arch,
    pub class: String,
    pub cache: Option<String>,
}

pub fn rows() -> Vec<Row> {
    include_str!("../data/replay_747.csv")
        .lines()
        .skip(1)
        .map(|line| {
            let cell: Vec<&str> = line.split(',').collect();
            Row {
                submit_ms: cell[0].parse::<u64>().unwrap() * 1000,
                run_ms: cell[1].parse::<u64>().unwrap() * 1000,
                cpu: cell[2].parse().unwrap(),
                mem_mib: cell[3].parse().unwrap(),
                arch: if cell[4] == "arm64" {
                    Arch::Arm64
                } else {
                    Arch::Amd64
                },
                class: cell[5].into(),
                cache: Some(cell[6]).filter(|c| !c.is_empty()).map(Into::into),
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
pub enum Shape {
    Healthy,
    MarsLimited,
    MarsGone,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Jobs {
    Portable,
    Pinned,
}

#[derive(Default)]
pub struct Spread {
    pub total_seconds: u64,
    pub p95_seconds: u64,
    pub max_seconds: u64,
}

impl Spread {
    fn of(mut seconds: Vec<u64>) -> Spread {
        seconds.sort_unstable();
        match seconds.len() {
            0 => Spread::default(),
            n => Spread {
                total_seconds: seconds.iter().sum(),
                p95_seconds: seconds[(n * 95 / 100).min(n - 1)],
                max_seconds: seconds[n - 1],
            },
        }
    }
}

pub struct Waits {
    pub started: usize,
    pub never_started: usize,
    pub start_wait: Spread,
    pub delay: Spread,
}

pub async fn replay(shape: Shape, jobs: Jobs) -> Waits {
    let limit = match shape {
        Shape::MarsLimited => "unreported_max_jobs = 2\n",
        _ => "",
    };
    let pool = pool(limit);
    if !matches!(shape, Shape::MarsGone) {
        pool.node("mars", Arch::Amd64, size(27, 27));
    }
    pool.node("macbook", Arch::Arm64, size(6, 19));
    let rows = rows();
    let start = pool.clock.now_ms();
    let mut next = 0;
    let mut waiting: Vec<(JobId, usize)> = Vec::new();
    let mut running: Vec<(u64, JobId)> = Vec::new();
    let mut delays: Vec<u64> = Vec::new();
    let mut starts: Vec<u64> = Vec::new();
    let mut idle = 0;
    let mut unfit = 0;
    let never_started = loop {
        let now = pool.clock.now_ms() - start;
        running.retain(|(end, job)| {
            if *end <= now {
                pool.end(*job);
            }
            *end > now
        });
        while next < rows.len() && rows[next].submit_ms <= now {
            let row = &rows[next];
            let spec = JobSpec {
                argv: vec!["cargo".into(), "test".into()],
                cpu: Some(row.cpu.to_string()),
                memory: Some(format!("{}MiB", row.mem_mib)),
                image: Some(
                    if jobs == Jobs::Pinned && row.arch == Arch::Arm64 {
                        "rust-arm64"
                    } else {
                        "rust"
                    }
                    .into(),
                ),
                idempotency_key: Some(format!("row-{next}")),
                class: Some(format!("c{}", row.class)),
                cache_key: row.cache.as_ref().map(|c| format!("k{c}")),
                ..JobSpec::default()
            };
            let request = match jobs {
                Jobs::Portable => pool.config.any_arch(spec).unwrap(),
                Jobs::Pinned => pool.config.request(spec).unwrap(),
            };
            waiting.push((pool.send(&request), next));
            next += 1;
        }
        pool.coordinator.report_load(
            "macbook",
            NodeLoad {
                cpu_pct: 0,
                io_pct: 0,
                memory_pct: 1,
                load1_x100: 100,
                cpu_busy_pct: Some(0),
            },
        );
        pool.tick().await;
        let mut still = Vec::new();
        for (job, index) in waiting {
            let status = pool.status(job);
            match status.state {
                JobState::Queued => still.push((job, index)),
                JobState::Unschedulable => unfit += 1,
                _ => {
                    let row = &rows[index];
                    let arch = status.request.platform.arch;
                    let run = match (row.arch, arch) {
                        (a, b) if a == b => row.run_ms,
                        (_, Arch::Arm64) => row.run_ms * ARM_RUN_PERMILLE / 1000,
                        _ => row.run_ms * 1000 / ARM_RUN_PERMILLE,
                    };
                    let best = match row.arch {
                        Arch::Amd64 => row.run_ms,
                        _ => row.run_ms * 1000 / ARM_RUN_PERMILLE,
                    };
                    running.push((now + run, job));
                    starts.push((now - row.submit_ms) / 1000);
                    delays.push((now + run - row.submit_ms - best) / 1000);
                }
            }
        }
        waiting = still;
        let due = [
            rows.get(next).map(|r| r.submit_ms),
            running.iter().map(|(end, _)| *end).min(),
        ];
        let Some(at) = due.into_iter().flatten().min() else {
            idle += 1;
            if waiting.is_empty() {
                break 0;
            }
            if jobs == Jobs::Pinned && idle >= 20 {
                break waiting.len();
            }
            let why = waiting
                .first()
                .map(|(job, _)| pool.status(*job).reason.unwrap_or_default())
                .unwrap_or_default();
            assert!(idle < 200, "{} jobs never started: {why}", waiting.len());
            pool.clock.advance(15_000);
            continue;
        };
        idle = 0;
        pool.clock.advance(at.saturating_sub(now).max(1000));
    };
    Waits {
        started: delays.len(),
        never_started: never_started + unfit,
        start_wait: Spread::of(starts),
        delay: Spread::of(delays),
    }
}
