#[path = "common/router_rig_747.rs"]
mod rig;

use busfactory_devq_core::clock::Clock;
use busfactory_devq_core::config::JobSpec;
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{Arch, JobId, JobState};
use rig::{pool, size};

const ARM_RUN_PERMILLE: u64 = 1300;

struct Row {
    submit_ms: u64,
    run_ms: u64,
    cpu: u64,
    mem_mib: u64,
    arch: Arch,
    class: String,
    cache: Option<String>,
}

fn rows() -> Vec<Row> {
    include_str!("data/replay_747.csv")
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
enum Shape {
    Healthy,
    MarsLimited,
    MarsGone,
}

struct Waits {
    total_seconds: u64,
    p95_seconds: u64,
    start_total_seconds: u64,
    jobs: usize,
}

async fn replay(router: &str, shape: Shape) -> Waits {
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
    let mut waits: Vec<u64> = Vec::new();
    let mut starts: Vec<u64> = Vec::new();
    let mut idle = 0;
    loop {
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
                image: Some("rust".into()),
                idempotency_key: Some(format!("row-{next}")),
                class: Some(format!("c{}", row.class)),
                cache_key: row.cache.as_ref().map(|c| format!("k{c}")),
                ..JobSpec::default()
            };
            let request = pool.config.any_arch(spec).unwrap();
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
                JobState::Unschedulable => {}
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
                    waits.push((now + run - row.submit_ms - best) / 1000);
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
            let why = waiting
                .first()
                .map(|(job, _)| pool.status(*job).reason.unwrap_or_default())
                .unwrap_or_default();
            assert!(idle < 200, "{} jobs never started: {why}", waiting.len());
            if waiting.is_empty() {
                break;
            }
            pool.clock.advance(15_000);
            continue;
        };
        pool.clock.advance(at.saturating_sub(now).max(1000));
    }
    waits.sort_unstable();
    Waits {
        total_seconds: waits.iter().sum(),
        start_total_seconds: starts.iter().sum(),
        p95_seconds: waits[(waits.len() * 95 / 100).min(waits.len() - 1)],
        jobs: waits.len(),
    }
}

async fn compare(shape: Shape, name: &str) -> (Waits, Waits) {
    let room = replay("room", shape).await;
    let finish = replay("finish", shape).await;
    println!(
        "REPLAY747 {name} jobs {} delay room total {}s p95 {}s finish total {}s p95 {}s, start wait room {}s finish {}s",
        room.jobs,
        room.total_seconds,
        room.p95_seconds,
        finish.total_seconds,
        finish.p95_seconds,
        room.start_total_seconds,
        finish.start_total_seconds
    );
    assert_eq!(room.jobs, finish.jobs);
    (room, finish)
}

#[test]
fn the_recorded_list_has_only_numbers_hashes_and_arches_747() {
    let text = include_str!("data/replay_747.csv");
    assert!(text.lines().count() > 200);
    for line in text.lines().skip(1) {
        let cell: Vec<&str> = line.split(',').collect();
        assert_eq!(cell.len(), 7, "{line}");
        for number in &cell[..4] {
            assert!(number.parse::<u64>().is_ok(), "{line}");
        }
        assert!(["amd64", "arm64"].contains(&cell[4]), "{line}");
        for hash in &cell[5..] {
            assert!(
                hash.is_empty() || (hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit())),
                "{line}"
            );
        }
    }
}

#[tokio::test]
async fn finish_stays_within_a_tenth_of_room_on_the_recorded_list_with_both_nodes_healthy_747() {
    let (room, finish) = compare(Shape::Healthy, "healthy").await;
    assert!(finish.total_seconds * 100 <= room.total_seconds * 110);
    assert!(finish.p95_seconds * 100 <= room.p95_seconds * 115);
}

#[tokio::test]
async fn finish_stays_within_a_tenth_of_room_with_mars_limited_to_two_jobs_747() {
    let (room, finish) = compare(Shape::MarsLimited, "mars limited").await;
    assert!(finish.total_seconds * 100 <= room.total_seconds * 110);
    assert!(finish.p95_seconds * 100 <= room.p95_seconds * 115);
}

#[tokio::test]
async fn finish_and_room_agree_when_only_one_node_is_left_747() {
    let (room, finish) = compare(Shape::MarsGone, "mars gone").await;
    assert_eq!(room.total_seconds, finish.total_seconds);
    assert_eq!(room.p95_seconds, finish.p95_seconds);
}
