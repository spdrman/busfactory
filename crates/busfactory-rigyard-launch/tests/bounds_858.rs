#![cfg(target_os = "linux")]

mod common;

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

use busfactory_rigyard_launch::bound::{bound_args, bound_env, pool_size};
use busfactory_rigyard_launch::jobserver::Jobserver;
use common::*;
use nix::fcntl::OFlag;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn acquire_all(path: &std::path::Path) -> (std::fs::File, usize) {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlag::O_NONBLOCK.bits())
        .open(path)
        .unwrap();
    let mut taken = 0;
    let mut byte = [0u8; 1];
    while let Ok(1) = file.read(&mut byte) {
        taken += 1;
    }
    (file, taken)
}

#[test]
fn jobs_follow_whole_cpus_rounded_down_with_a_floor_of_one_858() {
    let jobs: Vec<u32> = [
        CPU / 2,
        CPU,
        CPU + CPU / 2,
        2 * CPU,
        2 * CPU + 999_999_999,
        8 * CPU,
    ]
    .iter()
    .map(|n| spec(*n).jobs())
    .collect();
    assert_eq!(jobs, vec![1, 1, 1, 2, 2, 8]);
}

#[test]
fn a_spec_without_a_pids_limit_gets_the_depot_default_858() {
    assert_eq!(spec(CPU).pids_limit(), 1024);
    let mut s = spec(CPU);
    s.pids_max = Some(64);
    assert_eq!(s.pids_limit(), 64);
}

#[test]
fn the_allocation_name_carries_job_and_attempt_858() {
    let mut s = spec(CPU);
    s.attempt = 3;
    assert_eq!(s.name(), format!("rigyard-{}-3", jid(1)));
}

#[test]
fn every_tool_variable_is_set_from_the_allocation_858() {
    let env = bound_env(3, &env_of(&[]), None);
    for key in [
        "CARGO_BUILD_JOBS",
        "RUST_TEST_THREADS",
        "NEXTEST_TEST_THREADS",
        "CMAKE_BUILD_PARALLEL_LEVEL",
    ] {
        assert_eq!(env.get(key).map(String::as_str), Some("3"), "{key}");
    }
    assert!(!env.contains_key("MAKEFLAGS"));
}

#[test]
fn an_explicit_lower_value_wins_over_the_allocation_858() {
    let inherited = env_of(&[
        ("CARGO_BUILD_JOBS", "1"),
        ("RUST_TEST_THREADS", "2"),
        ("NEXTEST_TEST_THREADS", "3"),
    ]);
    let env = bound_env(4, &inherited, None);
    assert_eq!(env["CARGO_BUILD_JOBS"], "1");
    assert_eq!(env["RUST_TEST_THREADS"], "2");
    assert_eq!(env["NEXTEST_TEST_THREADS"], "3");
    assert_eq!(env["CMAKE_BUILD_PARALLEL_LEVEL"], "4");
}

#[test]
fn an_explicit_higher_value_is_cut_to_the_allocation_858() {
    let inherited = env_of(&[
        ("CARGO_BUILD_JOBS", "64"),
        ("RUST_TEST_THREADS", "5"),
        ("NEXTEST_TEST_THREADS", "4"),
    ]);
    let env = bound_env(4, &inherited, None);
    assert_eq!(env["CARGO_BUILD_JOBS"], "4");
    assert_eq!(env["RUST_TEST_THREADS"], "4");
    assert_eq!(env["NEXTEST_TEST_THREADS"], "4");
}

#[test]
fn values_that_are_not_a_positive_number_are_replaced_858() {
    for bad in [
        "",
        "0",
        "-1",
        "num-cpus",
        "default",
        "many",
        "1.5",
        " 2",
        "99999999999999999999",
    ] {
        let env = bound_env(2, &env_of(&[("CARGO_BUILD_JOBS", bad)]), None);
        assert_eq!(env["CARGO_BUILD_JOBS"], "2", "value {bad:?}");
    }
}

#[test]
fn a_jobserver_goes_into_makeflags_with_the_job_count_858() {
    let env = bound_env(3, &env_of(&[]), Some(3));
    assert_eq!(env["MAKEFLAGS"], " -j3 --jobserver-auth=3,4");
}

#[test]
fn an_inherited_jobserver_is_replaced_by_the_allocations_858() {
    let inherited = env_of(&[
        ("MAKEFLAGS", " -j64 --jobserver-auth=3,4"),
        ("MFLAGS", "-j64"),
    ]);
    let env = bound_env(2, &inherited, Some(2));
    assert_eq!(env["MAKEFLAGS"], " -j2 --jobserver-auth=3,4");
    assert_eq!(env["MFLAGS"], "");
}

#[test]
fn cargo_jobs_flags_are_cut_to_the_allocation_in_every_spelling_858() {
    for (given, want) in [
        (
            vec!["cargo", "build", "-j", "16"],
            vec!["cargo", "build", "-j", "4"],
        ),
        (
            vec!["cargo", "build", "-j16"],
            vec!["cargo", "build", "-j4"],
        ),
        (
            vec!["cargo", "build", "--jobs", "16"],
            vec!["cargo", "build", "--jobs", "4"],
        ),
        (
            vec!["cargo", "build", "--jobs=16"],
            vec!["cargo", "build", "--jobs=4"],
        ),
        (
            vec!["cargo", "build", "-j", "2"],
            vec!["cargo", "build", "-j", "2"],
        ),
        (vec!["cargo", "build", "-j1"], vec!["cargo", "build", "-j1"]),
        (
            vec!["cargo", "build", "-j", "0"],
            vec!["cargo", "build", "-j", "4"],
        ),
        (
            vec!["cargo", "build", "-j", "-2"],
            vec!["cargo", "build", "-j", "4"],
        ),
        (
            vec!["/usr/bin/cargo", "build", "-j8"],
            vec!["/usr/bin/cargo", "build", "-j4"],
        ),
    ] {
        assert_eq!(bound_args(4, &args(&given)), args(&want), "{given:?}");
    }
}

#[test]
fn test_thread_flags_are_cut_before_and_after_the_separator_858() {
    for (given, want) in [
        (
            vec!["cargo", "test", "--", "--test-threads", "64"],
            vec!["cargo", "test", "--", "--test-threads", "4"],
        ),
        (
            vec!["cargo", "test", "--", "--test-threads=64"],
            vec!["cargo", "test", "--", "--test-threads=4"],
        ),
        (
            vec!["cargo", "nextest", "run", "--test-threads", "64"],
            vec!["cargo", "nextest", "run", "--test-threads", "4"],
        ),
        (
            vec!["cargo", "nextest", "run", "--test-threads=num-cpus"],
            vec!["cargo", "nextest", "run", "--test-threads=4"],
        ),
        (
            vec!["cargo", "nextest", "run", "-j", "64"],
            vec!["cargo", "nextest", "run", "-j", "4"],
        ),
        (
            vec!["./target/debug/deps/t-1a2b", "--test-threads=64"],
            vec!["./target/debug/deps/t-1a2b", "--test-threads=4"],
        ),
        (
            vec!["cargo", "test", "--", "--test-threads=1"],
            vec!["cargo", "test", "--", "--test-threads=1"],
        ),
    ] {
        assert_eq!(bound_args(4, &args(&given)), args(&want), "{given:?}");
    }
}

#[test]
fn j_belongs_to_build_tools_only_858() {
    for tool in ["make", "gmake", "ninja", "cargo", "cargo-nextest"] {
        assert_eq!(
            bound_args(2, &args(&[tool, "-j", "9"])),
            args(&[tool, "-j", "2"]),
            "{tool}"
        );
    }
    for tool in ["jq", "ls", "./prog", "rsync"] {
        assert_eq!(
            bound_args(2, &args(&[tool, "-j", "9"])),
            args(&[tool, "-j", "9"]),
            "{tool}"
        );
    }
}

#[test]
fn arguments_that_are_not_parallelism_flags_pass_through_unchanged_858() {
    let given = args(&[
        "cargo",
        "test",
        "-p",
        "x",
        "--features",
        "j9",
        "--",
        "case-17",
        "-q",
    ]);
    assert_eq!(bound_args(2, &given), given);
    assert_eq!(bound_args(2, &args(&[])), args(&[]));
    let trailing = args(&["cargo", "build", "-j"]);
    assert_eq!(bound_args(2, &trailing), trailing);
}

#[test]
fn the_jobserver_holds_one_token_less_than_the_job_count_858() {
    let dir = tempfile::tempdir().unwrap();
    for (jobs, tokens) in [(1u32, 0usize), (2, 1), (4, 3), (8, 7)] {
        let path = dir.path().join(format!("js-{jobs}.fifo"));
        let server = Jobserver::create(&path, jobs - 1).unwrap();
        assert!(std::fs::metadata(server.path())
            .unwrap()
            .file_type()
            .is_fifo());
        let (_client, taken) = acquire_all(&path);
        assert_eq!(taken, tokens, "jobs {jobs}");
    }
}

#[test]
fn a_returned_token_can_be_taken_again_and_no_more_appear_858() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("js.fifo");
    let _server = Jobserver::create(&path, 2).unwrap();
    let (mut client, taken) = acquire_all(&path);
    assert_eq!(taken, 2);
    std::io::Write::write_all(&mut client, b"+").unwrap();
    let mut byte = [0u8; 1];
    assert_eq!(client.read(&mut byte).unwrap(), 1);
    assert!(client.read(&mut byte).is_err());
}

#[test]
fn removing_the_jobserver_removes_its_file_858() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("js.fifo");
    let server = Jobserver::create(&path, 1).unwrap();
    assert!(path.exists());
    server.remove().unwrap();
    assert!(!path.exists());
}

#[test]
fn two_allocations_get_their_own_jobserver_858() {
    let dir = tempfile::tempdir().unwrap();
    let a = Jobserver::create(&dir.path().join("a.fifo"), 1).unwrap();
    let b = Jobserver::create(&dir.path().join("b.fifo"), 3).unwrap();
    assert_ne!(a.path(), b.path());
    assert_eq!(acquire_all(a.path()).1, 1);
    assert_eq!(acquire_all(b.path()).1, 3);
}

fn pool(jobs: u32, env: &[(&str, &str)], list: &[&str]) -> u32 {
    pool_size(jobs, &bound_env(jobs, &env_of(env), None), &args(list))
}

#[test]
fn the_pool_is_the_allocation_unless_a_lower_explicit_setting_shrinks_it_858() {
    assert_eq!(pool(4, &[], &["cargo", "build"]), 4);
    assert_eq!(
        pool(4, &[("CARGO_BUILD_JOBS", "1")], &["cargo", "build"]),
        1
    );
    assert_eq!(
        pool(4, &[("CARGO_BUILD_JOBS", "64")], &["cargo", "build"]),
        4
    );
    assert_eq!(pool(4, &[], &["cargo", "build", "-j", "2"]), 2);
    assert_eq!(pool(4, &[], &["cargo", "build", "-j3"]), 3);
    assert_eq!(pool(4, &[], &["cargo", "build", "--jobs", "1"]), 1);
    assert_eq!(pool(4, &[], &["cargo", "build", "--jobs=2"]), 2);
    assert_eq!(pool(4, &[], &["make", "-j", "2", "all"]), 2);
    assert_eq!(
        pool(
            4,
            &[("CARGO_BUILD_JOBS", "3")],
            &["cargo", "build", "-j", "2"]
        ),
        2
    );
}

#[test]
fn flags_that_are_not_build_jobs_leave_the_pool_alone_858() {
    assert_eq!(
        pool(4, &[], &["cargo", "test", "--", "--test-threads=1"]),
        4
    );
    assert_eq!(pool(4, &[], &["jq", "-j", "1"]), 4);
    assert_eq!(pool(4, &[], &["cargo", "build", "-j", "x"]), 4);
}
