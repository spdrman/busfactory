#[path = "common/replay_747.rs"]
mod replay_run;
#[path = "common/router_rig_747.rs"]
mod rig;

use busfactory_devq_core::Arch;
use replay_run::{replay, rows, Jobs, Shape, Waits};

fn show(name: &str, shape: &str, w: &Waits) {
    println!(
        "PORTABLE747 {name} {shape}: started {} never {} | start wait total {}s p95 {}s max {}s | delay total {}s p95 {}s max {}s",
        w.started,
        w.never_started,
        w.start_wait.total_seconds,
        w.start_wait.p95_seconds,
        w.start_wait.max_seconds,
        w.delay.total_seconds,
        w.delay.p95_seconds,
        w.delay.max_seconds
    );
}

async fn both(shape: Shape, name: &str) -> (Waits, Waits) {
    let pinned = replay("room", shape, Jobs::Pinned).await;
    let portable = replay("room", shape, Jobs::Portable).await;
    show("pinned", name, &pinned);
    show("portable", name, &portable);
    (pinned, portable)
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
async fn with_both_nodes_healthy_portable_jobs_wait_less_in_total_and_at_p95_747() {
    let (pinned, portable) = both(Shape::Healthy, "healthy").await;
    assert_eq!(pinned.started + pinned.never_started, rows().len());
    assert_eq!(portable.started, rows().len());
    assert_eq!(pinned.started, rows().len());
    assert!(portable.start_wait.total_seconds < pinned.start_wait.total_seconds);
    assert!(portable.delay.total_seconds < pinned.delay.total_seconds);
    assert!(portable.start_wait.p95_seconds < pinned.start_wait.p95_seconds);
    assert!(portable.delay.p95_seconds < pinned.delay.p95_seconds);
}

#[tokio::test]
async fn with_mars_limited_to_two_jobs_portable_jobs_wait_less_in_total_747() {
    let (pinned, portable) = both(Shape::MarsLimited, "mars limited").await;
    assert_eq!(pinned.started, rows().len());
    assert_eq!(portable.started, rows().len());
    assert!(portable.start_wait.total_seconds < pinned.start_wait.total_seconds);
    assert!(portable.delay.total_seconds < pinned.delay.total_seconds);
}

#[tokio::test]
async fn with_mars_gone_every_portable_job_that_fits_the_macbook_starts_and_no_pinned_amd64_job_does_747(
) {
    let (pinned, portable) = both(Shape::MarsGone, "mars gone").await;
    let fits = |r: &replay_run::Row| r.cpu <= 6 && r.mem_mib <= 19 * 1024;
    let all = rows();
    let on_macbook = all.iter().filter(|r| fits(r)).count();
    let arm_fits = all
        .iter()
        .filter(|r| r.arch == Arch::Arm64 && fits(r))
        .count();
    assert!(arm_fits < on_macbook);
    assert_eq!(portable.started, on_macbook);
    assert_eq!(pinned.started, arm_fits);
    assert_eq!(portable.started + portable.never_started, all.len());
    assert_eq!(pinned.started + pinned.never_started, all.len());
}
