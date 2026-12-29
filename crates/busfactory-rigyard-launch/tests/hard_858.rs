#![cfg(target_os = "linux")]

mod common;

use std::fs;

use busfactory_rigyard_journal::schema::OomEvidence;
use busfactory_rigyard_launch::report::Ending;
use busfactory_rigyard_launch::spec::Level;
use common::*;

fn unproven(test: &str, why: &[String]) {
    eprintln!(
        "UNPROVEN {test}: no writable cgroup v2 subtree here: {}",
        why.join(" | ")
    );
}

fn hard_or_unproven(test: &str, launch: Launch) -> Option<Done> {
    let done = launch.run();
    if done.report.level == Level::Hard {
        return Some(done);
    }
    if std::env::var("RIGYARD_REQUIRE_HARD").is_ok() {
        panic!(
            "level {:?}: {:?}",
            done.report.level, done.report.why_not_hard
        );
    }
    unproven(test, &done.report.why_not_hard);
    None
}

fn self_test() -> Vec<String> {
    let done = Launch::new(CPU, &["true"]).system_cgroup().run();
    if done.report.level == Level::Hard {
        Vec::new()
    } else {
        done.report.why_not_hard
    }
}

#[test]
fn the_real_cgroup_tree_gives_the_hard_level_with_limits_applied_858() {
    let launch = Launch::fixture(2 * CPU, "noisy")
        .system_cgroup()
        .min("hard")
        .memory(512 * MIB)
        .pids(200);
    let Some(done) = hard_or_unproven("hard_level_with_limits", launch) else {
        return;
    };
    assert_eq!(done.code, 0);
    let applied = done
        .report
        .applied
        .expect("limits read back from the kernel");
    assert_eq!(applied.memory_max_bytes, Some(512 * MIB));
    assert_eq!(applied.memory_swap_max_bytes, Some(0));
    assert_eq!(applied.cpu_quota_us, Some(200_000));
    assert_eq!(applied.cpu_period_us, Some(100_000));
    assert_eq!(applied.pids_max, Some(200));
    let path = done.report.cgroup.expect("cgroup path");
    assert!(
        !std::path::Path::new(&path).exists(),
        "leaf {path} left behind"
    );
}

#[test]
fn the_kernel_kills_a_hog_and_the_counter_names_the_job_858() {
    let reasons = self_test();
    if !reasons.is_empty() {
        if std::env::var("RIGYARD_REQUIRE_HARD").is_ok() {
            panic!("{reasons:?}");
        }
        unproven("kernel_kills_a_hog", &reasons);
        return;
    }
    let hog = Launch::fixture(CPU, "hog")
        .system_cgroup()
        .min("hard")
        .memory(64 * MIB)
        .env("FIX_MB", "400");
    let neighbour = Launch::fixture(CPU, "kids")
        .system_cgroup()
        .min("hard")
        .memory(256 * MIB);
    let (hog_job, neighbour_job) = (hog.job, neighbour.job);
    let hog_run = std::thread::spawn(move || hog.run());
    let neighbour_run = std::thread::spawn(move || neighbour.run());
    let (hog, neighbour) = (hog_run.join().unwrap(), neighbour_run.join().unwrap());
    let Ending::OomKilled { kills } = hog.report.ending else {
        panic!("{:?}", hog.report.ending);
    };
    assert!(kills >= 1);
    let oom = hog.report.oom.expect("oom report");
    assert_eq!(oom.job_id, hog_job);
    assert_eq!(oom.evidence, OomEvidence::Proven);
    assert!(oom.oom_kill >= 1);
    assert_eq!(neighbour.report.ending, Ending::Exited { code: 0 });
    let quiet = neighbour.report.oom.expect("oom report");
    assert_eq!(
        (quiet.job_id, quiet.oom_kill, quiet.evidence),
        (neighbour_job, 0, OomEvidence::None)
    );
}

#[test]
fn the_kernel_stops_a_fork_storm_at_the_pids_limit_858() {
    let reasons = self_test();
    if !reasons.is_empty() {
        if std::env::var("RIGYARD_REQUIRE_HARD").is_ok() {
            panic!("{reasons:?}");
        }
        unproven("kernel_stops_a_fork_storm", &reasons);
        return;
    }
    let done = Launch::fixture(CPU, "storm_try")
        .system_cgroup()
        .min("hard")
        .pids(12)
        .env("FIX_N", "60")
        .run();
    let line = done
        .stdout
        .lines()
        .find(|l| l.starts_with("spawned="))
        .expect("storm line");
    let spawned: u32 = line["spawned=".len()..]
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(spawned < 12, "{line}");
    assert!(
        line.contains("failed=") && !line.ends_with("failed=0"),
        "{line}"
    );
    assert!(done.report.peaks.procs <= 12);
    assert_eq!(done.report.leftover, 0);
    let _ = fs::metadata("/sys/fs/cgroup");
}
