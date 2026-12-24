use busfactory_devq_core::clock::Clock;
use busfactory_devq_core::config::JobSpec;
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{Arch, JobId, JobState};

use crate::rig::{pool, size};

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

pub async fn replay(router: &str, shape: Shape, jobs: Jobs) -> Waits {
    let limit = match shape {
        Shape::MarsLimited => "unreported_max_jobs = 2\n",
        _ => "",
    };
    let pool = pool(&format!("router = \"{router}\"\n{limit}"));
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
