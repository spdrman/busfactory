#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use busfactory_rigyard_launch::report::{Ending, Report};
use common::*;

const OVERLAP_WHILE_A_COMPILER_EXITS: u32 = 1;
const CRATES: usize = 12;
const TEST_FNS: usize = 16;
const DOCTESTS: usize = 6;

fn write_file(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn many_units(root: &Path) {
    let members: Vec<String> = (0..CRATES).map(|i| format!("\"c{i}\"")).collect();
    write_file(
        &root.join("Cargo.toml"),
        &format!(
            "[workspace]\nresolver = \"2\"\nmembers = [{}]\n",
            members.join(", ")
        ),
    );
    for i in 0..CRATES {
        write_file(
            &root.join(format!("c{i}/Cargo.toml")),
            &format!("[package]\nname = \"c{i}\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n"),
        );
        write_file(
            &root.join(format!("c{i}/build.rs")),
            r#"use std::io::Write;
fn stamp(line: String) {
    if let Ok(path) = std::env::var("OVERLAP_LOG") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        f.write_all(line.as_bytes()).unwrap();
    }
}
fn now() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}
fn main() {
    let pid = std::process::id();
    stamp(format!("S {pid} {} build-script\n", now()));
    std::thread::sleep(std::time::Duration::from_millis(400));
    stamp(format!("E {pid} {}\n", now()));
}
"#,
        );
        write_file(
            &root.join(format!("c{i}/src/lib.rs")),
            &format!("pub fn n() -> u32 {{ {i} }}\n"),
        );
    }
}

fn many_tests(root: &Path) {
    write_file(
        &root.join("Cargo.toml"),
        "[package]\nname = \"tt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let mut lib = String::new();
    for i in 0..DOCTESTS {
        lib.push_str(&format!(
            "/// ```\n/// assert_eq!(tt::d{i}(), {i});\n/// ```\npub fn d{i}() -> u32 {{ {i} }}\n"
        ));
    }
    lib.push_str(
        r#"
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static MAX: AtomicUsize = AtomicUsize::new(0);

pub fn work() {
    let now = ACTIVE.fetch_add(1, SeqCst) + 1;
    MAX.fetch_max(now, SeqCst);
    let start = Instant::now();
    while ACTIVE.load(SeqCst) < 8 && start.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    MAX.fetch_max(ACTIVE.load(SeqCst), SeqCst);
    let mut child = std::process::Command::new("sleep").arg("0.2").spawn().unwrap();
    child.wait().unwrap();
    ACTIVE.fetch_sub(1, SeqCst);
    record(MAX.load(SeqCst));
}

pub fn record(value: usize) {
    if let Ok(out) = std::env::var("FIX_OUT") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(out).unwrap();
        f.write_all(format!("{value}\n").as_bytes()).unwrap();
    }
}
"#,
    );
    write_file(&root.join("src/lib.rs"), &lib);
    let mut tests = String::new();
    for i in 0..TEST_FNS {
        tests.push_str(&format!("#[test]\nfn t{i:02}() {{ tt::work(); }}\n"));
    }
    write_file(&root.join("tests/spread.rs"), &tests);
}

fn many_targets(root: &Path) {
    let names: Vec<String> = (0..8).map(|i| format!("t{i}")).collect();
    let mut text = format!("all: {}\n", names.join(" "));
    for n in &names {
        text.push_str(&format!("{n}:\n\t@sleep 0.3\n"));
    }
    write_file(&root.join("Makefile"), &text);
}

fn cargo(cpus: u64, args: &[&str], root: &Path, target: &Path) -> Launch {
    let mut command = vec!["cargo".to_owned()];
    command.extend(args.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = command.iter().map(String::as_str).collect();
    Launch::new(cpus * CPU, &refs)
        .flag("--cwd", &root.display().to_string())
        .env("CARGO_TARGET_DIR", &target.display().to_string())
        .env("RUSTUP_TOOLCHAIN", "1.89")
        .env("CARGO_NET_OFFLINE", "true")
}

fn peak(report: &Report, name: &str) -> u32 {
    report
        .peaks
        .by_comm
        .iter()
        .filter(|(k, _)| k.starts_with(name))
        .map(|(_, v)| *v)
        .max()
        .unwrap_or(0)
}

fn widest(report: &Report) -> u32 {
    peak(report, "rustc").max(peak(report, "build-script"))
}

fn max_in(path: &Path) -> usize {
    read_pids(path).into_iter().max().unwrap_or(0) as usize
}

fn host_triple() -> String {
    let out = Command::new("rustc")
        .arg("-vV")
        .env("RUSTUP_TOOLCHAIN", "1.89")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .unwrap()
}

fn build_with(cpus: u64, extra_env: &[(&str, &str)], extra_args: &[&str]) -> Done {
    let dir = tempfile::tempdir().unwrap();
    many_units(dir.path());
    let target = dir.path().join("target");
    let mut args = vec!["build", "--offline", "--workspace"];
    args.extend_from_slice(extra_args);
    let mut launch = cargo(cpus, &args, dir.path(), &target);
    for (k, v) in extra_env {
        launch = launch.env(k, v);
    }
    let done = launch.run();
    note(
        &format!("build cpus={cpus} env={extra_env:?} args={extra_args:?}"),
        &done,
    );
    done
}

#[test]
fn a_build_of_many_units_never_runs_more_than_the_allocation_858() {
    let done = build_with(2, &[], &[]);
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(
        peak(&done.report, "rustc") <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        done.report.peaks
    );
    assert!(
        peak(&done.report, "build-script") <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        done.report.peaks
    );
    assert!(
        peak(&done.report, "build-script") >= 1,
        "no build script was seen: {:?}",
        done.report.peaks
    );
    assert!(
        done.report.connections.is_empty(),
        "{:?}",
        done.report.connections
    );
    assert_eq!(done.report.leftover, 0);
}

fn exact_overlap(log: &str, keep: impl Fn(&str) -> bool) -> u32 {
    let wanted: std::collections::BTreeSet<&str> = log
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            match f.as_slice() {
                ["S", pid, _, first, ..] if keep(first) => Some(*pid),
                _ => None,
            }
        })
        .collect();
    let mut edges: Vec<(u128, i32)> = log
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            match f.as_slice() {
                ["S", pid, ns, ..] if wanted.contains(pid) => Some((ns.parse().unwrap(), 1)),
                ["E", pid, ns] if wanted.contains(pid) => Some((ns.parse().unwrap(), -1)),
                _ => None,
            }
        })
        .collect();
    edges.sort();
    let mut now = 0;
    let mut most = 0;
    for (_, delta) in edges {
        now += delta;
        most = most.max(now);
    }
    most as u32
}

#[test]
fn every_compiler_start_and_end_is_logged_and_the_overlap_is_exact_858() {
    let mut rows = Vec::new();
    for (cpus, jobs) in [(4u64, 1u32), (2, 2), (4, 2)] {
        for round in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            many_units(dir.path());
            let wrapper = dir.path().join("logwrap");
            write_file(
                &wrapper,
                "#!/bin/sh\nprintf 'S %s %s %s %s\\n' \"$$\" \"$(date +%s%N)\" \"$2\" \"$3\" >> \"$OVERLAP_LOG\"\n\"$@\"\nrc=$?\nprintf 'E %s %s\\n' \"$$\" \"$(date +%s%N)\" >> \"$OVERLAP_LOG\"\nexit $rc\n",
            );
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            let log = dir.path().join("overlap.log");
            let target = dir.path().join("target");
            let done = cargo(
                cpus,
                &[
                    "build",
                    "--offline",
                    "--workspace",
                    "--jobs",
                    &jobs.to_string(),
                ],
                dir.path(),
                &target,
            )
            .env("RUSTC_WRAPPER", &wrapper.display().to_string())
            .env("OVERLAP_LOG", &log.display().to_string())
            .run();
            assert_eq!(
                done.report.ending,
                Ending::Exited { code: 0 },
                "{}",
                done.stderr
            );
            let text = fs::read_to_string(&log).unwrap();
            let exact = exact_overlap(&text, |first| first == "--crate-name");
            let any = exact_overlap(&text, |first| first != "build-script");
            let scripts = exact_overlap(&text, |first| first == "build-script");
            let sampled_scripts = peak(&done.report, "build-script");
            let sampled = peak(&done.report, "rustc");
            let mut kinds: std::collections::BTreeMap<&str, u32> = Default::default();
            for first in text.lines().filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                match f.as_slice() {
                    ["S", _, _, first, ..] => Some(*first),
                    _ => None,
                }
            }) {
                *kinds.entry(first).or_default() += 1;
            }
            eprintln!(
                "EVIDENCE overlap cpus={cpus} jobs={jobs} round={round} compiles={exact} any_invocation={any} sampled={sampled} build_scripts={scripts} sampled_build_scripts={sampled_scripts} kinds={kinds:?}"
            );
            rows.push((jobs, exact.max(scripts), sampled));
        }
    }
    for (jobs, exact, sampled) in rows {
        assert!(exact >= 1, "no compiler was logged");
        assert!(
            exact <= jobs,
            "exact overlap {exact} above {jobs} jobs (sampled {sampled})"
        );
    }
}

#[test]
fn control_the_same_build_with_a_wider_allocation_does_fan_out_858() {
    let done = build_with(12, &[], &[]);
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(
        widest(&done.report) >= 4,
        "the sampler never saw a fan-out: {:?}",
        done.report.peaks
    );
}

#[test]
fn an_explicit_lower_setting_and_the_allocation_both_hold_858() {
    let low = build_with(4, &[("CARGO_BUILD_JOBS", "1")], &[]);
    assert_eq!(
        low.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        low.stderr
    );
    assert!(
        widest(&low.report) <= 1 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        low.report.peaks
    );

    let high = build_with(2, &[("CARGO_BUILD_JOBS", "16")], &[]);
    assert!(
        widest(&high.report) <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        high.report.peaks
    );

    let flag_high = build_with(2, &[], &["-j", "16"]);
    assert!(
        widest(&flag_high.report) <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        flag_high.report.peaks
    );
    assert_eq!(
        flag_high
            .report
            .args
            .iter()
            .filter(|a| a.as_str() == "2")
            .count(),
        1
    );

    let flag_low = build_with(4, &[], &["--jobs=1"]);
    assert!(
        widest(&flag_low.report) <= 1 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        flag_low.report.peaks
    );
}

#[test]
fn test_threads_and_doctests_stay_inside_the_allocation_858() {
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    let out = dir.path().join("max");
    let target = dir.path().join("target");
    let done = cargo(2, &["test", "--offline"], dir.path(), &target)
        .env("FIX_OUT", &out.display().to_string())
        .run();
    note("cargo 2 cpus &['test', '--offline'] max-in-file", &done);
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(
        done.stdout.contains(&format!("{TEST_FNS} passed")),
        "{}",
        done.stdout
    );
    assert!(
        done.stdout.contains(&format!("{DOCTESTS} passed")),
        "{}",
        done.stdout
    );
    assert!(
        max_in(&out) >= 1 && max_in(&out) <= 2,
        "max concurrent tests {}",
        max_in(&out)
    );
    assert!(peak(&done.report, "sleep") <= 2, "{:?}", done.report.peaks);
    assert!(
        peak(&done.report, "rustc") <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        done.report.peaks
    );
    assert_eq!(done.report.leftover, 0);
}

#[test]
fn concurrent_counter_appends_never_merge_lines_858() {
    const THREADS: usize = 4;
    const ROUNDS: usize = 500;
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    write_file(
        &dir.path().join("tests/hammer.rs"),
        &format!(
            "#[test]\nfn hammer() {{\n    let threads: Vec<_> = (0..{THREADS}).map(|_| std::thread::spawn(|| for _ in 0..{ROUNDS} {{ tt::record(2) }})).collect();\n    for t in threads {{ t.join().unwrap(); }}\n}}\n"
        ),
    );
    let out = dir.path().join("max");
    let done = Command::new("cargo")
        .args(["test", "--offline", "--test", "hammer"])
        .current_dir(dir.path())
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .env("RUSTUP_TOOLCHAIN", "1.89")
        .env("CARGO_NET_OFFLINE", "true")
        .env("FIX_OUT", &out)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let text = fs::read_to_string(&out).unwrap();
    let odd: Vec<&str> = text.lines().filter(|l| *l != "2").take(5).collect();
    assert_eq!(text.lines().count(), THREADS * ROUNDS);
    assert!(odd.is_empty(), "lines that are not a whole 2: {odd:?}");
}

#[test]
fn control_a_wider_allocation_runs_more_tests_at_once_858() {
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    let out = dir.path().join("max");
    let target = dir.path().join("target");
    let done = cargo(8, &["test", "--offline"], dir.path(), &target)
        .env("FIX_OUT", &out.display().to_string())
        .run();
    note("cargo 8 cpus &['test', '--offline'] max-in-file", &done);
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(max_in(&out) >= 4, "max concurrent tests {}", max_in(&out));
}

#[test]
fn an_explicit_test_thread_setting_is_honoured_when_it_is_lower_858() {
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    let out = dir.path().join("max");
    let target = dir.path().join("target");
    let done = cargo(
        8,
        &["test", "--offline", "--", "--test-threads=1"],
        dir.path(),
        &target,
    )
    .env("FIX_OUT", &out.display().to_string())
    .run();
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert_eq!(max_in(&out), 1);

    let out_high = dir.path().join("max-high");
    let high = cargo(
        2,
        &["test", "--offline", "--", "--test-threads=64"],
        dir.path(),
        &target,
    )
    .env("FIX_OUT", &out_high.display().to_string())
    .run();
    assert_eq!(
        high.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        high.stderr
    );
    assert!(
        max_in(&out_high) <= 2,
        "max concurrent tests {}",
        max_in(&out_high)
    );
}

#[test]
fn a_custom_test_runner_and_its_children_stay_inside_the_allocation_858() {
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    let out = dir.path().join("max");
    let runs = dir.path().join("runner-pids");
    let runner = dir.path().join("runner.sh");
    fs::write(
        &runner,
        format!("#!/bin/sh\necho $$ >> {}\nexec \"$@\"\n", runs.display()),
    )
    .unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let target = dir.path().join("target");
    let config = format!("target.{}.runner=\"{}\"", host_triple(), runner.display());
    let done = cargo(
        2,
        &["test", "--offline", "--config", &config, "--test", "spread"],
        dir.path(),
        &target,
    )
    .env("FIX_OUT", &out.display().to_string())
    .run();
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(!read_pids(&runs).is_empty(), "the runner never ran");
    assert!(max_in(&out) <= 2, "max concurrent tests {}", max_in(&out));
    assert!(peak(&done.report, "sleep") <= 2, "{:?}", done.report.peaks);
    assert!(peak(&done.report, "spread") <= 2, "{:?}", done.report.peaks);
    assert!(peak(&done.report, "spread") >= 1, "{:?}", done.report.peaks);

    let wide_dir = tempfile::tempdir().unwrap();
    many_tests(wide_dir.path());
    let wide = cargo(
        8,
        &["nextest", "run", "--offline"],
        wide_dir.path(),
        &wide_dir.path().join("target"),
    )
    .run();
    note("control cargo 8 cpus nextest run", &wide);
    assert!(
        peak(&wide.report, "spread") >= 4,
        "the sampler never saw nextest fan out: {:?}",
        wide.report.peaks
    );
}

#[test]
fn a_make_build_stays_inside_the_allocation_and_a_wider_one_does_not_858() {
    let dir = tempfile::tempdir().unwrap();
    many_targets(dir.path());
    let root = dir.path().display().to_string();
    let bounded = Launch::new(2 * CPU, &["make", "-C", &root, "all"]).run();
    assert_eq!(
        bounded.report.ending,
        Ending::Exited { code: 0 },
        "{}{}",
        bounded.stdout,
        bounded.stderr
    );
    assert!(
        peak(&bounded.report, "sleep") <= 2,
        "{:?}",
        bounded.report.peaks
    );
    let wide = Launch::new(8 * CPU, &["make", "-C", &root, "all"]).run();
    assert_eq!(
        wide.report.ending,
        Ending::Exited { code: 0 },
        "{}{}",
        wide.stdout,
        wide.stderr
    );
    assert!(peak(&wide.report, "sleep") >= 4, "{:?}", wide.report.peaks);
}

fn sccache_env(dir: &Path) -> Vec<(String, String)> {
    vec![
        ("RUSTC_WRAPPER".into(), "sccache".into()),
        (
            "SCCACHE_DIR".into(),
            dir.join("sccache").display().to_string(),
        ),
        ("SCCACHE_SERVER_PORT".into(), "43226".into()),
    ]
}

fn sccache_present() -> bool {
    Command::new("sccache")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn an_sccache_build_started_inside_the_allocation_is_counted_and_cleaned_up_858() {
    if !sccache_present() {
        eprintln!("UNPROVEN sccache: sccache is not installed in this passenger");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    many_units(dir.path());
    let target = dir.path().join("target");
    let mut launch = cargo(
        2,
        &["build", "--offline", "--workspace"],
        dir.path(),
        &target,
    );
    for (k, v) in sccache_env(dir.path()) {
        launch = launch.env(&k, &v);
    }
    let done = launch.run();
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(
        peak(&done.report, "rustc") <= 2 + OVERLAP_WHILE_A_COMPILER_EXITS,
        "{:?}",
        done.report.peaks
    );
    assert!(
        done.report.stragglers.iter().any(|s| s.contains("sccache")),
        "the cache server was not found at the end: {:?}",
        done.report.stragglers
    );
    assert_eq!(done.report.leftover, 0);
    let _ = Command::new("sccache")
        .arg("--stop-server")
        .envs(sccache_env(dir.path()))
        .output();
}

#[test]
fn control_an_sccache_server_started_outside_compiles_outside_the_allocation_858() {
    if !sccache_present() {
        eprintln!("UNPROVEN sccache: sccache is not installed in this passenger");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    many_units(dir.path());
    let target = dir.path().join("target");
    let started = Command::new("sccache")
        .arg("--start-server")
        .envs(sccache_env(dir.path()))
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let mut launch = cargo(
        2,
        &["build", "--offline", "--workspace"],
        dir.path(),
        &target,
    );
    for (k, v) in sccache_env(dir.path()) {
        launch = launch.env(&k, &v);
    }
    let done = launch.run();
    let stats = Command::new("sccache")
        .arg("--show-stats")
        .envs(sccache_env(dir.path()))
        .output()
        .unwrap();
    let _ = Command::new("sccache")
        .arg("--stop-server")
        .envs(sccache_env(dir.path()))
        .output();
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    let stats = String::from_utf8_lossy(&stats.stdout).into_owned();
    let requests: u32 = stats
        .lines()
        .find(|l| l.starts_with("Compile requests") && !l.contains("executed"))
        .and_then(|l| l.split_whitespace().last())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert!(
        requests >= CRATES as u32,
        "the outside server served {requests} requests: {stats}"
    );
    assert!(
        done.report
            .stragglers
            .iter()
            .all(|s| !s.contains("sccache")),
        "the server was inside the allocation after all: {:?}",
        done.report.stragglers
    );
}

#[test]
fn nextest_is_bounded_when_it_is_installed_858() {
    let present = Command::new("cargo")
        .args(["nextest", "--version"])
        .env("RUSTUP_TOOLCHAIN", "1.89")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !present {
        eprintln!("UNPROVEN nextest: cargo-nextest is not installed in this passenger");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    many_tests(dir.path());
    let out = dir.path().join("max");
    let target = dir.path().join("target");
    let done = cargo(2, &["nextest", "run", "--offline"], dir.path(), &target)
        .env("FIX_OUT", &out.display().to_string())
        .run();
    note(
        "cargo 2 cpus &['nextest', 'run', '--offline'] max-in-file",
        &done,
    );
    assert_eq!(
        done.report.ending,
        Ending::Exited { code: 0 },
        "{}",
        done.stderr
    );
    assert!(peak(&done.report, "sleep") <= 2, "{:?}", done.report.peaks);
}
