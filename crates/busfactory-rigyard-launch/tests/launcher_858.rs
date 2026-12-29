#![cfg(target_os = "linux")]

mod common;

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use busfactory_rigyard_admission::model::{Probe, ProbeResult, Status};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_launch::report::Ending;
use busfactory_rigyard_launch::spec::Level;
use common::*;
use nix::fcntl::OFlag;
use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;

fn env_path(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn append_pid() {
    let path = env_path("FIX_PIDS");
    if path.is_empty() {
        return;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{}", std::process::id()).unwrap();
}

fn spawn_self(mode: &str, own_group: bool) -> std::process::Child {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "fixture_entry_858",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("RIGYARD_FIXTURE", mode)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    if own_group {
        cmd.process_group(0);
    }
    cmd.spawn().unwrap()
}

fn lines_in(path: &str) -> usize {
    fs::read_to_string(path)
        .map(|t| t.lines().count())
        .unwrap_or(0)
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(600));
    }
}

fn term_flag() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, flag.clone()).unwrap();
    flag
}

fn write_marker() {
    let dir = env_path("FIX_DIR");
    fs::write(
        Path::new(&dir).join(format!("term-{}", std::process::id())),
        "",
    )
    .unwrap();
}

fn fixture_main(mode: &str) -> ! {
    match mode {
        "noisy" => {
            println!("out-line");
            eprintln!("err-line");
            std::process::exit(0)
        }
        "exit7" => std::process::exit(7),
        "sigkill_self" => {
            kill(Pid::this(), Signal::SIGKILL).unwrap();
            sleep_forever()
        }
        "marker" => {
            fs::write(Path::new(&env_path("FIX_DIR")).join("ran"), "").unwrap();
            std::process::exit(0)
        }
        "echo_env" => {
            for key in [
                "CARGO_BUILD_JOBS",
                "RUST_TEST_THREADS",
                "NEXTEST_TEST_THREADS",
                "CMAKE_BUILD_PARALLEL_LEVEL",
                "MAKEFLAGS",
            ] {
                println!("{key}={}", env_path(key));
            }
            std::process::exit(0)
        }
        "tokens" => {
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(OFlag::O_NONBLOCK.bits())
                .open("/proc/self/fd/3")
                .unwrap();
            let mut taken = 0;
            let mut byte = [0u8; 1];
            while let Ok(1) = file.read(&mut byte) {
                taken += 1;
            }
            println!("tokens={taken}");
            std::process::exit(0)
        }
        "eof" => {
            let mut text = Vec::new();
            std::io::stdin().read_to_end(&mut text).unwrap();
            println!("eof:{}", text.len());
            std::process::exit(0)
        }
        "pwd" => {
            println!("cwd={}", std::env::current_dir().unwrap().display());
            std::process::exit(0)
        }
        "hog" => {
            let mb: usize = env_path("FIX_MB").parse().unwrap();
            let mut keep = Vec::new();
            for i in 0..mb {
                keep.push(vec![1u8; 1 << 20]);
                if i % 16 == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            append_pid();
            std::hint::black_box(&keep);
            sleep_forever()
        }
        "sleeper" => {
            append_pid();
            sleep_forever()
        }
        "storm" => {
            append_pid();
            let n: usize = env_path("FIX_N").parse().unwrap();
            let mut kids: Vec<_> = (0..n).map(|_| spawn_self("sleeper", false)).collect();
            for kid in &mut kids {
                kid.wait().unwrap();
            }
            sleep_forever()
        }
        "storm_try" => {
            let n: usize = env_path("FIX_N").parse().unwrap();
            let (mut ok, mut failed) = (0, 0);
            for _ in 0..n {
                match Command::new("sleep").arg("30").stdin(Stdio::null()).spawn() {
                    Ok(_) => ok += 1,
                    Err(_) => failed += 1,
                }
            }
            println!("spawned={ok} failed={failed}");
            std::process::exit(0)
        }
        "daemon_mid" => {
            append_pid();
            spawn_self("sleeper", true);
            std::process::exit(0)
        }
        "daemon" => {
            append_pid();
            spawn_self("daemon_mid", true);
            let path = env_path("FIX_PIDS");
            while lines_in(&path) < 3 {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::process::exit(0)
        }
        "tree" => {
            append_pid();
            let mut kids = [
                spawn_self("sleeper", false),
                spawn_self("sleeper", false),
                spawn_self("daemon_mid", true),
            ];
            for kid in &mut kids {
                kid.wait().unwrap();
            }
            sleep_forever()
        }
        "term" => {
            let flag = term_flag();
            append_pid();
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            write_marker();
            std::process::exit(0)
        }
        "term_tree" => {
            let flag = term_flag();
            append_pid();
            let mut child = spawn_self("term", false);
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            write_marker();
            child.wait().unwrap();
            std::process::exit(0)
        }
        "deaf" => {
            let _flag = term_flag();
            append_pid();
            sleep_forever()
        }
        "connect" => {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let _client = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _server = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(800));
            std::process::exit(0)
        }
        "kids" => {
            let mut kids: Vec<_> = (0..5)
                .map(|_| Command::new("sleep").arg("1").spawn().unwrap())
                .collect();
            for kid in &mut kids {
                kid.wait().unwrap();
            }
            std::process::exit(0)
        }
        other => panic!("unknown fixture {other}"),
    }
}

#[test]
fn fixture_entry_858() {
    if let Ok(mode) = std::env::var("RIGYARD_FIXTURE") {
        fixture_main(&mode);
    }
}

fn dead(pids: &[i32]) -> bool {
    wait_until(|| pids.iter().all(|p| !alive(*p)))
}

fn survivors(pids: &[i32]) -> Vec<i32> {
    pids.iter().copied().filter(|p| alive(*p)).collect()
}

fn reap(pids: &[i32]) {
    for pid in pids {
        let _ = kill(Pid::from_raw(*pid), Signal::SIGKILL);
    }
}

fn host_ready(ledger: &mut Ledger, slots: u32) {
    let probe = Probe {
        machine_id: "m".into(),
        taken: 0,
        nano_cpus: 8 * CPU,
        memory_bytes: 16 * GIB,
        gpus: 0,
        devices: Vec::new(),
        labels: Vec::new(),
    };
    ledger
        .record_probe("local", &ProbeResult::Reported(probe), 0)
        .unwrap();
    ledger
        .set_limits(
            "local",
            &busfactory_rigyard_admission::model::Limits {
                slots,
                headroom_nano_cpus: 0,
                headroom_memory_bytes: 0,
                max_probe_age: 60,
            },
            0,
        )
        .unwrap();
}

#[test]
fn a_job_finishes_under_a_stated_limit_without_touching_the_network_858() {
    let done = Launch::fixture(2 * CPU, "noisy").run();
    assert_eq!(done.code, 0);
    assert_eq!(done.report.ending, Ending::Exited { code: 0 });
    assert_eq!(done.report.level, Level::Reduced);
    assert_eq!(done.report.required, Level::Reduced);
    assert!(!done.report.why_not_hard.is_empty());
    assert_eq!(
        (
            done.report.nano_cpus,
            done.report.memory_bytes,
            done.report.pids_max,
            done.report.jobs
        ),
        (2 * CPU, 4 * GIB, 1024, 2)
    );
    assert!(
        done.report.connections.is_empty(),
        "{:?}",
        done.report.connections
    );
    assert_eq!(done.report.leftover, 0);
    assert!(done.report.stragglers.is_empty());
    assert!(done.stdout.contains("out-line") && done.stderr.contains("err-line"));
    assert!(
        done.stderr.contains("protection: reduced"),
        "{}",
        done.stderr
    );
}

#[test]
fn the_exit_code_of_the_command_is_the_exit_code_of_the_launcher_858() {
    let done = Launch::fixture(CPU, "exit7").run();
    assert_eq!(done.code, 7);
    assert_eq!(done.report.ending, Ending::Exited { code: 7 });
    let killed = Launch::fixture(CPU, "sigkill_self").run();
    assert_eq!(killed.code, 137);
    assert_eq!(killed.report.ending, Ending::Signaled { signal: 9 });
}

#[test]
fn the_bounded_variables_reach_the_command_and_the_report_858() {
    let done = Launch::fixture(3 * CPU, "echo_env")
        .env_remove("CARGO_BUILD_JOBS")
        .env_remove("RUST_TEST_THREADS")
        .env_remove("NEXTEST_TEST_THREADS")
        .run();
    for line in [
        "CARGO_BUILD_JOBS=3",
        "RUST_TEST_THREADS=3",
        "NEXTEST_TEST_THREADS=3",
        "CMAKE_BUILD_PARALLEL_LEVEL=3",
        "MAKEFLAGS= -j3 --jobserver-auth=3,4",
    ] {
        assert!(
            done.stdout.contains(line),
            "{line} missing in {}",
            done.stdout
        );
    }
    assert_eq!(done.report.bound_env["CARGO_BUILD_JOBS"], "3");
    let lower = Launch::fixture(3 * CPU, "echo_env")
        .env("CARGO_BUILD_JOBS", "1")
        .env("RUST_TEST_THREADS", "99")
        .run();
    assert!(lower.stdout.contains("CARGO_BUILD_JOBS=1"));
    assert!(lower.stdout.contains("RUST_TEST_THREADS=3"));
}

#[test]
fn the_tool_gets_a_jobserver_with_one_token_less_than_the_jobs_858() {
    for (cpus, tokens) in [(1, 0), (2, 1), (4, 3)] {
        let done = Launch::fixture(cpus * CPU, "tokens").run();
        assert!(
            done.stdout.contains(&format!("tokens={tokens}")),
            "{cpus} cpus: {}",
            done.stdout
        );
    }
}

#[test]
fn a_lower_explicit_setting_shrinks_the_jobserver_too_858() {
    let done = Launch::fixture(4 * CPU, "tokens")
        .env("CARGO_BUILD_JOBS", "1")
        .run();
    assert!(done.stdout.contains("tokens=0"), "{}", done.stdout);
    assert_eq!(
        done.report.bound_env["MAKEFLAGS"],
        " -j1 --jobserver-auth=3,4"
    );
    assert_eq!(done.report.bound_env["RUST_TEST_THREADS"], "4");
}

#[test]
fn the_jobserver_file_is_gone_after_the_run_858() {
    let done = Launch::fixture(2 * CPU, "noisy").run();
    let left: Vec<_> = fs::read_dir(done.dir.path().join("work"))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn command_line_parallelism_is_cut_before_the_command_starts_858() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("cargo");
    fs::write(&script, "#!/bin/sh\necho \"args:$*\"\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let path = script.display().to_string();
    let done = Launch::new(
        2 * CPU,
        &[&path, "build", "-j", "9", "--", "--test-threads=64"],
    )
    .run();
    assert!(
        done.stdout.contains("args:build -j 2 -- --test-threads=2"),
        "{}",
        done.stdout
    );
    assert_eq!(
        done.report.args.last().map(String::as_str),
        Some("--test-threads=2")
    );
    let low = Launch::new(8 * CPU, &[&path, "build", "-j", "1"]).run();
    assert!(low.stdout.contains("args:build -j 1"), "{}", low.stdout);
}

#[test]
fn the_command_reads_an_empty_stdin_858() {
    let done = Launch::fixture(CPU, "eof").run();
    assert!(done.stdout.contains("eof:0"), "{}", done.stdout);
}

#[test]
fn the_command_runs_in_the_directory_it_was_given_858() {
    let target = tempfile::tempdir().unwrap();
    let want = target.path().canonicalize().unwrap();
    let done = Launch::fixture(CPU, "pwd")
        .flag("--cwd", &want.display().to_string())
        .run();
    assert!(
        done.stdout.contains(&format!("cwd={}", want.display())),
        "{}",
        done.stdout
    );
}

#[test]
fn a_job_that_needs_a_hard_limit_is_refused_on_a_reduced_host_and_never_starts_858() {
    let marker_dir = tempfile::tempdir().unwrap();
    let done = Launch::fixture(CPU, "marker")
        .min("hard")
        .env("FIX_DIR", &marker_dir.path().display().to_string())
        .run();
    assert_eq!(done.code, 71);
    let Ending::Refused { reason } = &done.report.ending else {
        panic!("{:?}", done.report.ending);
    };
    for part in ["hard", "reduced", "cgroup", "--min-level reduced"] {
        assert!(reason.contains(part), "{part} missing in {reason}");
    }
    assert!(done.stderr.contains(reason.as_str()), "{}", done.stderr);
    assert!(!marker_dir.path().join("ran").exists(), "the command ran");
    assert_eq!(done.report.level, Level::Reduced);
    assert_eq!(done.report.required, Level::Hard);
    assert_eq!(done.report.leftover, 0);
    assert_eq!(done.report.peaks.samples, 0);
}

#[test]
fn without_a_process_table_the_level_is_none_and_it_is_said_858() {
    let marker_dir = tempfile::tempdir().unwrap();
    let blind = marker_dir.path().join("no-proc").display().to_string();
    let refused = Launch::fixture(CPU, "marker")
        .flag("--proc-dir", &blind)
        .env("FIX_DIR", &marker_dir.path().display().to_string())
        .run();
    assert_eq!(refused.code, 71);
    assert_eq!(refused.report.level, Level::None);
    assert!(!marker_dir.path().join("ran").exists());
    let allowed = Launch::fixture(CPU, "marker")
        .flag("--proc-dir", &blind)
        .min("none")
        .env("FIX_DIR", &marker_dir.path().display().to_string())
        .run();
    assert_eq!(allowed.code, 0);
    assert_eq!(allowed.report.level, Level::None);
    assert!(
        allowed.stderr.contains("protection: none"),
        "{}",
        allowed.stderr
    );
    assert!(marker_dir.path().join("ran").exists());
}

#[test]
fn a_double_forked_daemon_is_found_and_killed_when_the_command_ends_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let done = Launch::fixture(CPU, "daemon")
        .env("FIX_PIDS", &pids.display().to_string())
        .run();
    note("daemon", &done);
    assert_eq!(done.report.ending, Ending::Exited { code: 0 });
    let all = read_pids(&pids);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(dead(&all), "alive: {:?}", survivors(&all));
    assert!(!done.report.stragglers.is_empty(), "{:?}", done.report);
    assert_eq!(done.report.leftover, 0);
}

#[test]
fn control_a_group_signal_alone_would_miss_the_daemon_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let mut root = Command::new(std::env::current_exe().unwrap());
    root.args([
        "--exact",
        "fixture_entry_858",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("RIGYARD_FIXTURE", "daemon")
    .env("FIX_PIDS", &pids)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .process_group(0);
    let mut child = root.spawn().unwrap();
    child.wait().unwrap();
    let all = read_pids(&pids);
    assert_eq!(all.len(), 3);
    let _ = killpg(Pid::from_raw(child.id() as i32), Signal::SIGKILL);
    let escaped = survivors(&all);
    reap(&all);
    assert!(
        !escaped.is_empty(),
        "the daemon died with the group, so the control proves nothing"
    );
}

#[test]
fn killing_the_launcher_leaves_no_descendant_alive_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let launch = Launch::fixture(CPU, "tree").env("FIX_PIDS", &pids.display().to_string());
    let mut client = launch.spawn();
    let all = wait_for_pids(&pids, 4);
    assert!(all.iter().filter(|p| alive(**p)).count() >= 3);
    client.kill().unwrap();
    client.wait().unwrap();
    let gone = dead(&all);
    let left = survivors(&all);
    reap(&all);
    assert!(gone, "orphans left: {left:?}");
    assert!(wait_until(|| launch.report_path().exists()));
    let report: busfactory_rigyard_launch::report::Report =
        serde_json::from_str(&fs::read_to_string(launch.report_path()).unwrap()).unwrap();
    assert_eq!(report.ending, Ending::ClientGone);
    assert_eq!(report.leftover, 0);
}

#[test]
fn a_terminate_signal_reaches_every_process_of_the_job_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let launch = Launch::fixture(CPU, "term_tree")
        .env("FIX_PIDS", &pids.display().to_string())
        .env("FIX_DIR", &work.path().display().to_string());
    let mut client = launch.spawn();
    let all = wait_for_pids(&pids, 2);
    kill(Pid::from_raw(client.id() as i32), Signal::SIGTERM).unwrap();
    let status = client.wait().unwrap();
    assert_eq!(status.code(), Some(143));
    for pid in &all {
        assert!(
            work.path().join(format!("term-{pid}")).exists(),
            "pid {pid} saw no TERM"
        );
    }
    let report: busfactory_rigyard_launch::report::Report =
        serde_json::from_str(&fs::read_to_string(launch.report_path()).unwrap()).unwrap();
    assert_eq!(report.ending, Ending::Terminated { signal: 15 });
    assert_eq!(report.leftover, 0);
}

#[test]
fn a_process_that_ignores_terminate_is_killed_after_the_grace_samples_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let launch = Launch::fixture(CPU, "deaf")
        .flag("--grace-samples", "20")
        .env("FIX_PIDS", &pids.display().to_string());
    let mut client = launch.spawn();
    let all = wait_for_pids(&pids, 1);
    kill(Pid::from_raw(client.id() as i32), Signal::SIGTERM).unwrap();
    let status = client.wait().unwrap();
    assert_eq!(status.code(), Some(143));
    assert!(dead(&all), "alive: {:?}", survivors(&all));
    let report: busfactory_rigyard_launch::report::Report =
        serde_json::from_str(&fs::read_to_string(launch.report_path()).unwrap()).unwrap();
    assert_eq!(report.ending, Ending::Terminated { signal: 15 });
    assert_eq!(report.leftover, 0);
}

#[test]
fn a_job_over_its_memory_is_killed_with_the_numbers_and_leaves_nothing_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let done = Launch::fixture(CPU, "hog")
        .memory(64 * MIB)
        .env("FIX_MB", "400")
        .env("FIX_PIDS", &pids.display().to_string())
        .run();
    note("hog", &done);
    let Ending::MemoryLimit {
        rss_bytes,
        limit_bytes,
    } = done.report.ending
    else {
        panic!("{:?}", done.report.ending);
    };
    assert_eq!(limit_bytes, 64 * MIB);
    assert!(rss_bytes > 64 * MIB);
    assert_eq!(done.code, 137);
    assert!(done.report.peaks.rss_bytes > 64 * MIB);
    assert_eq!(done.report.leftover, 0);
    assert!(dead(&read_pids(&pids)));
}

#[test]
fn a_job_inside_its_memory_is_not_touched_858() {
    let done = Launch::fixture(CPU, "kids").memory(256 * MIB).run();
    assert_eq!(done.report.ending, Ending::Exited { code: 0 });
}

#[test]
fn a_job_over_its_process_count_is_killed_and_leaves_nothing_858() {
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let done = Launch::fixture(CPU, "storm")
        .pids(10)
        .env("FIX_N", "40")
        .env("FIX_PIDS", &pids.display().to_string())
        .run();
    note("storm", &done);
    let Ending::PidsLimit { count, limit } = done.report.ending else {
        panic!("{:?}", done.report.ending);
    };
    assert_eq!(limit, 10);
    assert!(count > 10);
    assert_eq!(done.code, 137);
    assert_eq!(done.report.leftover, 0);
    let all = read_pids(&pids);
    assert!(dead(&all), "alive: {:?}", survivors(&all));
}

#[test]
fn the_sampler_sees_every_child_of_the_job_858() {
    let done = Launch::fixture(CPU, "kids").pids(50).run();
    note("kids", &done);
    assert_eq!(done.report.ending, Ending::Exited { code: 0 });
    assert!(
        done.report.peaks.by_comm.get("sleep").copied().unwrap_or(0) >= 5,
        "{:?}",
        done.report.peaks
    );
    assert!(done.report.peaks.procs >= 6);
    assert!(done.report.peaks.samples > 0);
}

#[test]
fn a_connection_opened_by_the_job_is_reported_858() {
    let done = Launch::fixture(CPU, "connect").run();
    assert_eq!(done.code, 0);
    assert!(
        done.report
            .connections
            .iter()
            .any(|c| c.contains("127.0.0.1")),
        "{:?}",
        done.report.connections
    );
}

#[test]
fn an_admitted_run_releases_its_reservation_when_the_tree_is_gone_858() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 2);
    ledger.submit(&submission(1, 2 * CPU, GIB), 1).unwrap();
    let admitted = ledger.admit(1).unwrap().remove(0);
    let done = Launch::fixture(2 * CPU, "noisy")
        .flag("--job", &admitted.job_id.to_string())
        .flag("--reservation", &admitted.reservation_id)
        .flag("--ledger", &path.display().to_string())
        .flag("--now", "5")
        .run();
    assert_eq!(done.code, 0);
    assert!(done.report.released);
    assert_eq!(
        ledger.status(admitted.job_id, 1, 6).unwrap(),
        Status::Released
    );
    assert!(ledger.check().unwrap().is_empty());
}

#[test]
fn a_failed_command_still_releases_its_reservation_858() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 1);
    ledger.submit(&submission(1, CPU, GIB), 1).unwrap();
    let admitted = ledger.admit(1).unwrap().remove(0);
    let done = Launch::fixture(CPU, "exit7")
        .flag("--job", &admitted.job_id.to_string())
        .flag("--reservation", &admitted.reservation_id)
        .flag("--ledger", &path.display().to_string())
        .run();
    assert_eq!(done.code, 7);
    assert!(done.report.released);
    assert_eq!(
        ledger.status(admitted.job_id, 1, 6).unwrap(),
        Status::Released
    );
}

#[test]
fn a_queued_job_is_refused_and_never_starts_858() {
    let dir = tempfile::tempdir().unwrap();
    let marker_dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 1);
    ledger.submit(&submission(1, CPU, GIB), 1).unwrap();
    ledger.submit(&submission(2, CPU, GIB), 1).unwrap();
    ledger.admit(1).unwrap();
    let done = Launch::fixture(CPU, "marker")
        .flag("--job", &jid(2).to_string())
        .flag("--reservation", "whatever")
        .flag("--ledger", &path.display().to_string())
        .env("FIX_DIR", &marker_dir.path().display().to_string())
        .run();
    assert_eq!(done.code, 71);
    let Ending::Refused { reason } = &done.report.ending else {
        panic!("{:?}", done.report.ending);
    };
    assert!(
        reason.contains("not admitted") && reason.contains("slots_full"),
        "{reason}"
    );
    assert!(!marker_dir.path().join("ran").exists());
    assert!(!done.report.released);
    assert!(matches!(
        ledger.status(jid(2), 1, 2).unwrap(),
        Status::Queued(_)
    ));
}

#[test]
fn a_reservation_that_is_not_the_jobs_is_refused_and_stays_held_858() {
    let dir = tempfile::tempdir().unwrap();
    let marker_dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 2);
    ledger.submit(&submission(1, CPU, GIB), 1).unwrap();
    let admitted = ledger.admit(1).unwrap().remove(0);
    let done = Launch::fixture(CPU, "marker")
        .flag("--job", &admitted.job_id.to_string())
        .flag("--reservation", "forged-reservation")
        .flag("--ledger", &path.display().to_string())
        .env("FIX_DIR", &marker_dir.path().display().to_string())
        .run();
    assert_eq!(done.code, 71);
    assert!(!marker_dir.path().join("ran").exists());
    assert!(matches!(
        ledger.status(admitted.job_id, 1, 2).unwrap(),
        Status::Admitted(_)
    ));
}

#[test]
fn an_unknown_or_already_released_job_is_refused_858() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 2);
    let unknown = Launch::fixture(CPU, "marker")
        .flag("--job", &jid(9).to_string())
        .flag("--ledger", &path.display().to_string())
        .run();
    assert_eq!(unknown.code, 71);
    ledger.submit(&submission(1, CPU, GIB), 1).unwrap();
    let admitted = ledger.admit(1).unwrap().remove(0);
    ledger.release(&admitted.reservation_id, 2).unwrap();
    let again = Launch::fixture(CPU, "marker")
        .flag("--job", &admitted.job_id.to_string())
        .flag("--reservation", &admitted.reservation_id)
        .flag("--ledger", &path.display().to_string())
        .run();
    assert_eq!(again.code, 71);
}

#[test]
fn a_launcher_killed_mid_run_still_releases_once_the_tree_is_gone_858() {
    let dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let pids = work.path().join("pids");
    let path = dir.path().join("admission.sqlite");
    let mut ledger = Ledger::open(&path).unwrap();
    host_ready(&mut ledger, 1);
    ledger.submit(&submission(1, CPU, GIB), 1).unwrap();
    let admitted = ledger.admit(1).unwrap().remove(0);
    let launch = Launch::fixture(CPU, "tree")
        .flag("--job", &admitted.job_id.to_string())
        .flag("--reservation", &admitted.reservation_id)
        .flag("--ledger", &path.display().to_string())
        .env("FIX_PIDS", &pids.display().to_string());
    let mut client = launch.spawn();
    let all = wait_for_pids(&pids, 4);
    assert!(matches!(
        ledger.status(admitted.job_id, 1, 3).unwrap(),
        Status::Admitted(_)
    ));
    client.kill().unwrap();
    client.wait().unwrap();
    assert!(dead(&all));
    assert!(wait_until(
        || ledger.status(admitted.job_id, 1, 9).unwrap() == Status::Released
    ));
    assert!(ledger.check().unwrap().is_empty());
}
