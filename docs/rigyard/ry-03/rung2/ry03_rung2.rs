use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{mpsc, Notify};

use crate::common::offrigd_bin;
use offrig::cli::{ConflictPolicyArg, RunArgs};
use offrig::config::{ResolvedConfig, ENV_OFFRIG_CONFIG};
use offrig::error::OffrigError;
use offrig::progress::ProgressEvent;
use offrig::provider::fake::FakeProvider;
use offrig::runner::{
    build_daemon_run_request, execute_run_core, CoreRunError, ExecutionSink, RunExecutionResult,
    RunInputControl, RunIoConfig,
};
use offrig::sync::{SyncStats, WorktreeLayout};
use offrig::telemetry::WritebackStats;

static SEQ: AtomicU64 = AtomicU64::new(1);

struct Base {
    path: PathBuf,
}

impl Base {
    fn new() -> Self {
        let root = std::env::var("RY03_BASE").unwrap_or_else(|_| "/tmp".to_string());
        let path = PathBuf::from(root).join(format!(
            "ry03-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone, Debug)]
enum Ev {
    Sync(u64, bool),
    Started,
    Out(Vec<u8>),
    Err(Vec<u8>),
    Warn(String),
    Wb(u64, u64, Vec<String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Trip {
    Never,
    Started,
    Sentinel,
}

struct Rec {
    log: Arc<Mutex<Vec<Ev>>>,
    trip: Trip,
    hit: Arc<Notify>,
    sentinel: &'static [u8],
    on_started: Option<Box<dyn Fn() + Send>>,
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

#[async_trait]
impl ExecutionSink for Rec {
    async fn progress(&mut self, _event: ProgressEvent) -> Result<(), OffrigError> {
        Ok(())
    }

    async fn warning(&mut self, message: String) -> Result<(), OffrigError> {
        self.log.lock().unwrap().push(Ev::Warn(message));
        Ok(())
    }

    async fn sync_complete(
        &mut self,
        _sandbox: &str,
        stats: &SyncStats,
    ) -> Result<(), OffrigError> {
        self.log
            .lock()
            .unwrap()
            .push(Ev::Sync(stats.files_uploaded, stats.fast_path));
        Ok(())
    }

    async fn run_started(&mut self, _run_id: u64, _sandbox: &str) -> Result<(), OffrigError> {
        self.log.lock().unwrap().push(Ev::Started);
        if let Some(action) = &self.on_started {
            action();
        }
        if self.trip == Trip::Started {
            self.hit.notify_one();
        }
        Ok(())
    }

    async fn stdout(&mut self, bytes: &[u8]) -> Result<(), OffrigError> {
        self.log.lock().unwrap().push(Ev::Out(bytes.to_vec()));
        if self.trip == Trip::Sentinel && contains(bytes, self.sentinel) {
            self.hit.notify_one();
        }
        Ok(())
    }

    async fn stderr(&mut self, bytes: &[u8]) -> Result<(), OffrigError> {
        self.log.lock().unwrap().push(Ev::Err(bytes.to_vec()));
        Ok(())
    }

    async fn writeback_complete(
        &mut self,
        _sandbox: &str,
        stats: &WritebackStats,
    ) -> Result<(), OffrigError> {
        self.log.lock().unwrap().push(Ev::Wb(
            stats.files_written,
            stats.files_deleted,
            stats.conflicts.clone(),
        ));
        Ok(())
    }
}

struct Run {
    log: Vec<Ev>,
    res: Option<Result<RunExecutionResult, Box<CoreRunError>>>,
}

fn base_args() -> RunArgs {
    RunArgs {
        rig: Some("local".to_string()),
        env: Vec::new(),
        secret: Vec::new(),
        port: Vec::new(),
        reverse_port: Vec::new(),
        no_ports: false,
        json: None,
        report_file: None,
        tty: false,
        no_tty: true,
        isolated: false,
        recreate: false,
        ro: false,
        pull: Vec::new(),
        conflict: None,
        no_daemon: true,
    }
}

fn io() -> RunIoConfig {
    RunIoConfig {
        stdin_is_tty: false,
        stdout_is_tty: false,
        forward_local_stdin: false,
    }
}

fn isolated_config(root: &Path) -> ResolvedConfig {
    ResolvedConfig::load_with_env(root, |k| {
        (k == ENV_OFFRIG_CONFIG).then(|| "/dev/null".to_string())
    })
    .unwrap()
}

async fn drive_with(
    provider: &FakeProvider,
    repo: &Path,
    args: &RunArgs,
    cmd: &[&str],
    trip: Trip,
    sentinel: &'static [u8],
    on_started: Option<Box<dyn Fn() + Send>>,
) -> Run {
    let cmdv: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
    let layout = WorktreeLayout::discover(repo).unwrap();
    let cfg = isolated_config(repo);
    let req = build_daemon_run_request(&cfg, &layout, args, &cmdv, io(), false).unwrap();
    let (_tx, rx) = mpsc::channel::<RunInputControl>(8);
    let log = Arc::new(Mutex::new(Vec::new()));
    let hit = Arc::new(Notify::new());
    let mut sink = Rec {
        log: Arc::clone(&log),
        trip,
        hit: Arc::clone(&hit),
        sentinel,
        on_started,
    };
    let res = if trip == Trip::Never {
        Some(execute_run_core(provider, None, req, rx, &mut sink).await)
    } else {
        tokio::select! {
            biased;
            _ = hit.notified() => None,
            r = execute_run_core(provider, None, req, rx, &mut sink) => Some(r),
        }
    };
    let log = log.lock().unwrap().clone();
    Run { log, res }
}

async fn drive(provider: &FakeProvider, repo: &Path, cmd: &[&str]) -> Run {
    drive_with(provider, repo, &base_args(), cmd, Trip::Never, b"", None).await
}

fn outcome(run: &Run) -> String {
    match &run.res {
        Some(Ok(v)) => format!("ok exit={}", v.exit_code),
        Some(Err(e)) => format!(
            "err exit={} code={} remote_exit={:?}",
            e.error.exit_code(),
            e.error.error_code(),
            e.remote_exit_code
        ),
        None => "dropped".to_string(),
    }
}

fn exit_of(run: &Run) -> Option<u8> {
    match &run.res {
        Some(Ok(v)) => Some(v.exit_code),
        Some(Err(e)) => Some(e.error.exit_code()),
        None => None,
    }
}

fn streams(run: &Run) -> (Vec<u8>, Vec<u8>) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    for ev in &run.log {
        match ev {
            Ev::Out(b) => out.extend_from_slice(b),
            Ev::Err(b) => err.extend_from_slice(b),
            _ => {}
        }
    }
    (out, err)
}

fn order_violations(run: &Run) -> Vec<String> {
    let mut bad = Vec::new();
    let mut started = None;
    let mut sync = None;
    let mut wb = None;
    let mut last_io = None;
    for (i, ev) in run.log.iter().enumerate() {
        match ev {
            Ev::Sync(..) => sync = Some(i),
            Ev::Started => started = Some(i),
            Ev::Out(_) | Ev::Err(_) => {
                if started.is_none() {
                    bad.push(format!("io before started at {i}"));
                }
                last_io = Some(i);
            }
            Ev::Wb(..) => wb = Some(i),
            Ev::Warn(_) => {}
        }
    }
    if let (Some(s), Some(r)) = (sync, started) {
        if s > r {
            bad.push("sync after started".to_string());
        }
    }
    if let (Some(w), Some(l)) = (wb, last_io) {
        if w < l {
            bad.push("writeback before last io".to_string());
        }
    }
    bad
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn make_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "."]);
    fs::write(repo.join(".gitignore"), "ignored.log\n").unwrap();
    fs::write(repo.join("a.txt"), b"a-v1").unwrap();
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "user.email=ry03@example.invalid",
            "-c",
            "user.name=ry03",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    repo
}

fn provider_in(root: &Path) -> FakeProvider {
    FakeProvider::new(offrigd_bin(), root.join("sb"))
}

fn report(case: &str, fields: &str) {
    println!("RY03R2|{case}|{fields}");
}

fn scan(dir: &Path, needle: &str, hits: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            scan(&path, needle, hits);
        } else if meta.is_file() && meta.len() < 50_000_000 {
            if let Ok(bytes) = fs::read(&path) {
                if contains(&bytes, needle.as_bytes()) {
                    hits.push(path);
                }
            }
        }
    }
}

fn comm_of(pid: &str) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn cargo_fixture(repo: &Path) {
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"ry03fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "#[test]\nfn pass_a() {\n    assert_eq!(1 + 1, 2);\n}\n\n#[test]\nfn fail_one() {\n    assert_eq!(1 + 1, 3);\n}\n",
    )
    .unwrap();
}

#[tokio::test]
async fn ry03_r2_exit_codes_through_real_worker() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    cargo_fixture(&repo);
    let provider = provider_in(&base.path);
    let cases: Vec<(&str, Vec<&str>, u8)> = vec![
        (
            "cargo_pass",
            vec![
                "sh",
                "-c",
                "CARGO_TARGET_DIR=$PWD/target cargo test --offline -q -- pass_",
            ],
            0,
        ),
        (
            "cargo_fail",
            vec![
                "sh",
                "-c",
                "CARGO_TARGET_DIR=$PWD/target cargo test --offline -q -- fail_one",
            ],
            101,
        ),
        ("false", vec!["false"], 1),
        ("exit7", vec!["sh", "-c", "exit 7"], 7),
        ("exit124", vec!["sh", "-c", "exit 124"], 124),
        ("exit125", vec!["sh", "-c", "exit 125"], 125),
        ("exit126", vec!["sh", "-c", "exit 126"], 126),
        ("exit127", vec!["sh", "-c", "exit 127"], 127),
    ];
    let mut failures = Vec::new();
    for (name, cmd, want) in cases {
        let run = drive(&provider, &repo, &cmd).await;
        let (out, err) = streams(&run);
        let got = exit_of(&run);
        let bad = order_violations(&run);
        report(
            name,
            &format!(
                "outcome={} want={} order_violations={:?} stdout_bytes={} stderr_bytes={} stdout_tail={:?}",
                outcome(&run),
                want,
                bad,
                out.len(),
                err.len(),
                String::from_utf8_lossy(&out[out.len().saturating_sub(120)..])
            ),
        );
        let text = String::from_utf8_lossy(&out).to_string();
        let content_ok = match name {
            "cargo_pass" => text.contains("1 passed"),
            "cargo_fail" => text.contains("1 failed"),
            _ => true,
        };
        if got != Some(want) || !bad.is_empty() || !content_ok {
            failures.push(name);
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

#[tokio::test]
async fn ry03_r2_stream_complete_and_ordered() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    let provider = provider_in(&base.path);

    let two = drive(
        &provider,
        &repo,
        &[
            "sh",
            "-c",
            "i=0; while [ $i -lt 200 ]; do echo out$i; echo err$i >&2; i=$((i+1)); done",
        ],
    )
    .await;
    let (out, err) = streams(&two);
    let want_out: String = (0..200).map(|i| format!("out{i}\n")).collect();
    let want_err: String = (0..200).map(|i| format!("err{i}\n")).collect();
    let kinds: String = two
        .log
        .iter()
        .take(12)
        .map(|e| match e {
            Ev::Sync(..) => 'S',
            Ev::Started => 'R',
            Ev::Out(_) => 'o',
            Ev::Err(_) => 'e',
            Ev::Warn(_) => 'w',
            Ev::Wb(..) => 'W',
        })
        .collect();
    report(
        "interleave",
        &format!(
            "outcome={} stdout_exact={} stderr_exact={} first_events={} order_violations={:?}",
            outcome(&two),
            out == want_out.as_bytes(),
            err == want_err.as_bytes(),
            kinds,
            order_violations(&two)
        ),
    );
    assert_eq!(out, want_out.as_bytes());
    assert_eq!(err, want_err.as_bytes());
    assert!(order_violations(&two).is_empty());

    let big = drive(&provider, &repo, &["seq", "1", "1000000"]).await;
    let (bigout, _) = streams(&big);
    let want_big: String = (1..=1_000_000u32).map(|i| format!("{i}\n")).collect();
    let chunks = big.log.iter().filter(|e| matches!(e, Ev::Out(_))).count();
    report(
        "large_output",
        &format!(
            "outcome={} bytes={} want_bytes={} exact={} chunks={}",
            outcome(&big),
            bigout.len(),
            want_big.len(),
            bigout == want_big.as_bytes(),
            chunks
        ),
    );
    assert_eq!(bigout, want_big.as_bytes());

    let raw = drive(&provider, &repo, &["printf", "\\377\\376ok\\n"]).await;
    let (rawout, _) = streams(&raw);
    let report_stdout = match &raw.res {
        Some(Ok(v)) => format!("{:?}", v.report.stdout),
        _ => "none".to_string(),
    };
    report(
        "invalid_utf8",
        &format!(
            "outcome={} sink_bytes={:?} report_stdout={}",
            outcome(&raw),
            rawout,
            report_stdout
        ),
    );
    assert_eq!(rawout, vec![0xff, 0xfe, b'o', b'k', b'\n']);
}

#[tokio::test]
async fn ry03_r2_sync_classes_and_writeback() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    fs::write(repo.join("a.txt"), b"a-dirty-longer").unwrap();
    fs::write(repo.join("u.txt"), b"untracked").unwrap();
    fs::write(repo.join("ignored.log"), b"ignored").unwrap();
    fs::write(repo.join(".env"), b"UNTRACKED_DOTENV=ry03-dotenv\n").unwrap();
    fs::create_dir_all(repo.join("target")).unwrap();
    fs::write(repo.join("target/x"), b"remote-only-dir").unwrap();
    let provider = provider_in(&base.path);

    let look = drive(
        &provider,
        &repo,
        &[
            "sh",
            "-c",
            "for f in a.txt u.txt ignored.log .env target/x .git/HEAD; do if [ -e \"$f\" ]; then echo \"$f=PRESENT:$(cat $f | head -c 40)\"; else echo \"$f=ABSENT\"; fi; done; echo cwd=$PWD; echo parent=$(cat /proc/$PPID/comm)",
        ],
    )
    .await;
    let (out, _) = streams(&look);
    let text = String::from_utf8_lossy(&out).to_string();
    report(
        "arrived",
        &format!(
            "outcome={} lines={:?}",
            outcome(&look),
            text.lines().collect::<Vec<_>>()
        ),
    );
    assert!(text.contains("a.txt=PRESENT:a-dirty-longer"));
    assert!(text.contains("u.txt=PRESENT:untracked"));

    let edit = drive(
        &provider,
        &repo,
        &[
            "sh",
            "-c",
            "echo remote-a > a.txt; echo remote-u > u.txt; echo remote-ign > ignored.log; echo remote-env > .env; echo created > created.txt; rm -f u.txt",
        ],
    )
    .await;
    let read = |p: &str| fs::read_to_string(repo.join(p)).unwrap_or_else(|_| "ABSENT".to_string());
    report(
        "writeback",
        &format!(
            "outcome={} local_a={:?} local_u={:?} local_ignored={:?} local_env={:?} local_created={:?} local_target_x={:?}",
            outcome(&edit),
            read("a.txt"),
            read("u.txt"),
            read("ignored.log"),
            read(".env"),
            read("created.txt"),
            read("target/x")
        ),
    );
    assert_eq!(exit_of(&edit), Some(0));
}

#[tokio::test]
async fn ry03_r2_same_size_edit_after_sync() {
    let n = 30;
    let variants: [(&str, &str, &str); 3] = [
        ("same_size_immediate", "printf a-v2 > a.txt", "a-v2"),
        (
            "same_size_after_50ms",
            "sleep 0.05; printf a-v2 > a.txt",
            "a-v2",
        ),
        ("longer_immediate", "printf a-v22 > a.txt", "a-v22"),
    ];
    let mut summary = Vec::new();
    for (name, script, want) in variants {
        let mut lost = 0;
        for _ in 0..n {
            let base = Base::new();
            let repo = make_repo(&base.path);
            let provider = provider_in(&base.path);
            let run = drive(&provider, &repo, &["sh", "-c", script]).await;
            let got = fs::read_to_string(repo.join("a.txt")).unwrap_or_default();
            if exit_of(&run) != Some(0) || got != want {
                lost += 1;
            }
        }
        report(name, &format!("runs={n} edit_not_written_back={lost}"));
        summary.push((name, lost));
    }
    println!("RY03R2|same_size_summary|{summary:?}");
}

#[tokio::test]
async fn ry03_r2_conflicting_writes() {
    for (name, policy) in [
        ("fail", ConflictPolicyArg::Fail),
        ("keep_local", ConflictPolicyArg::KeepLocal),
        ("overwrite", ConflictPolicyArg::Overwrite),
    ] {
        let base = Base::new();
        let repo = make_repo(&base.path);
        let provider = provider_in(&base.path);
        let proceed = base.path.join("proceed");
        let local_file = repo.join("a.txt");
        let proceed_in = proceed.clone();
        let action: Box<dyn Fn() + Send> = Box::new(move || {
            fs::write(&local_file, b"local-edit-longer").unwrap();
            fs::write(&proceed_in, b"go").unwrap();
        });
        let mut args = base_args();
        args.conflict = Some(policy);
        let script = format!(
            "while [ ! -e {} ]; do sleep 0.01; done; printf remote-edit > a.txt",
            proceed.display()
        );
        let run = drive_with(
            &provider,
            &repo,
            &args,
            &["sh", "-c", &script],
            Trip::Never,
            b"",
            Some(action),
        )
        .await;
        let local = fs::read_to_string(repo.join("a.txt")).unwrap_or_default();
        let mut remote_copy = Vec::new();
        scan(&base.path.join("sb"), "remote-edit", &mut remote_copy);
        let wb = run.log.iter().find_map(|e| match e {
            Ev::Wb(w, d, c) => Some(format!("written={w} deleted={d} conflicts={c:?}")),
            _ => None,
        });
        report(
            &format!("conflict_{name}"),
            &format!(
                "outcome={} local_a={:?} remote_version_kept_in_sandbox={} wb={:?}",
                outcome(&run),
                local,
                !remote_copy.is_empty(),
                wb
            ),
        );
        if name == "fail" {
            assert_eq!(exit_of(&run), Some(124));
            assert_eq!(local, "local-edit-longer");
            assert!(!remote_copy.is_empty());
        }
    }
}

#[tokio::test]
async fn ry03_r2_disconnect_before_start() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    let marker = base.path.join("marker-before");
    let provider = FakeProvider::new(PathBuf::from("/nonexistent/offrigd"), base.path.join("sb"));
    let script = format!("touch {}", marker.display());
    let run = drive(&provider, &repo, &["sh", "-c", &script]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    report(
        "disconnect_before_start",
        &format!(
            "outcome={} marker_present={} events={}",
            outcome(&run),
            marker.exists(),
            run.log.len()
        ),
    );
    assert!(matches!(run.res, Some(Err(_))));
    assert!(!marker.exists());
    assert!(!run.log.iter().any(|e| matches!(e, Ev::Started)));
}

#[tokio::test]
async fn ry03_r2_inprocess_abort_mid_run() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    let provider = provider_in(&base.path);
    let b = &base.path;
    let script = format!(
        "touch {b}/started; echo STARTED; sleep 2; touch {b}/after",
        b = b.display()
    );
    let run = drive_with(
        &provider,
        &repo,
        &base_args(),
        &["sh", "-c", &script],
        Trip::Sentinel,
        b"STARTED",
        None,
    )
    .await;
    assert!(run.res.is_none());
    tokio::time::sleep(Duration::from_secs(4)).await;
    report(
        "inprocess_abort_mid_run",
        &format!(
            "outcome={} command_started={} command_ran_to_the_end={}",
            outcome(&run),
            b.join("started").exists(),
            b.join("after").exists()
        ),
    );
}

#[tokio::test]
async fn ry03_r2_child_client() {
    let Ok(dir) = std::env::var("RY03_CHILD_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let mode = std::env::var("RY03_CHILD_MODE").unwrap_or_default();
    let repo = dir.join("repo");
    let provider = provider_in(&dir);
    let d = dir.display();
    let script = if mode == "mid" {
        format!(
            "echo $$ > {d}/pid; cat /proc/$PPID/comm > {d}/ppid; pwd > {d}/pwd; touch {d}/started; sleep 3; touch {d}/after"
        )
    } else {
        format!("head -c 100000000 /dev/zero > big.bin; echo new > small.txt; touch {d}/cmd-done")
    };
    let _ = drive(&provider, &repo, &["sh", "-c", &script]).await;
}

fn spawn_child(dir: &Path, mode: &str) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ry03_rung2::ry03_r2_child_client",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("RY03_CHILD_DIR", dir)
        .env("RY03_CHILD_MODE", mode)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

async fn wait_for(path: &Path, limit_ms: u64) -> bool {
    let mut waited = 0;
    while !path.exists() && waited < limit_ms {
        tokio::time::sleep(Duration::from_millis(1)).await;
        waited += 1;
    }
    path.exists()
}

fn processes_mentioning(dir: &Path) -> Vec<String> {
    let needle = dir.to_string_lossy().to_string();
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let cmdline = fs::read(format!("/proc/{name}/cmdline")).unwrap_or_default();
        if contains(&cmdline, needle.as_bytes()) {
            found.push(format!("{name}:{}", comm_of(&name)));
        }
    }
    found
}

#[tokio::test]
async fn ry03_r2_client_killed_mid_run() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    let provider = provider_in(&base.path);
    drop(provider);
    let b = &base.path;
    let mut child = spawn_child(b, "mid");
    let started = wait_for(&b.join("started"), 120_000).await;
    child.kill().unwrap();
    let _ = child.wait();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let ppid = fs::read_to_string(b.join("ppid")).unwrap_or_default();
    let pwd = fs::read_to_string(b.join("pwd")).unwrap_or_default();
    let pid = fs::read_to_string(b.join("pid")).unwrap_or_default();
    let alive = !pid.trim().is_empty() && Path::new(&format!("/proc/{}", pid.trim())).exists();
    let after = b.join("after").exists();
    report(
        "client_killed_mid_run",
        &format!(
            "command_started={} parent_comm={:?} cwd_inside_client_worktree={} command_alive_6s_after_client_kill={} ran_to_the_end={} processes_still_mentioning_the_run_dir={:?}",
            started,
            ppid.trim(),
            pwd.trim().starts_with(repo.to_str().unwrap()),
            alive,
            after,
            processes_mentioning(b)
        ),
    );
    assert!(started);
    assert_eq!(ppid.trim(), "offrigd");
    assert!(!pwd.trim().starts_with(repo.to_str().unwrap()));
    assert!(
        !after,
        "the remote command ran to the end after the client was killed"
    );
    assert!(!alive);
}

#[tokio::test]
async fn ry03_r2_client_killed_during_writeback() {
    let mut states = Vec::new();
    let mut bad = 0;
    for _ in 0..5 {
        let base = Base::new();
        let repo = make_repo(&base.path);
        let b = &base.path;
        let mut child = spawn_child(b, "wb");
        let done = wait_for(&b.join("cmd-done"), 120_000).await;
        child.kill().unwrap();
        let _ = child.wait();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let big = fs::metadata(repo.join("big.bin")).map(|m| m.len()).ok();
        let small = fs::read_to_string(repo.join("small.txt")).ok();
        let a = fs::read_to_string(repo.join("a.txt")).unwrap_or_default();
        let leftovers: Vec<String> = fs::read_dir(&repo)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| {
                n != ".git"
                    && n != ".gitignore"
                    && n != "a.txt"
                    && n != "big.bin"
                    && n != "small.txt"
            })
            .collect();
        let partial = matches!(big, Some(len) if len != 100_000_000);
        if !done || partial || !leftovers.is_empty() || a != "a-v1" {
            bad += 1;
        }
        states.push(format!(
            "cmd_done={done} big={big:?} small={small:?} a={a:?} leftovers={leftovers:?}"
        ));
    }
    report(
        "client_killed_during_writeback",
        &format!("runs=5 unsafe_states={bad} states={states:?}"),
    );
    assert_eq!(bad, 0);
}

#[tokio::test]
async fn ry03_r2_two_lanes() {
    let base = Base::new();
    let lane_a = base.path.join("lane-a");
    let lane_b = base.path.join("lane-b");
    fs::create_dir_all(&lane_a).unwrap();
    fs::create_dir_all(&lane_b).unwrap();
    let repo_a = make_repo(&lane_a);
    let repo_b = make_repo(&lane_b);
    fs::write(repo_a.join("a.txt"), b"lane-A-dirty").unwrap();
    fs::write(repo_b.join("a.txt"), b"lane-B-dirty").unwrap();
    fs::write(repo_a.join("only-a.txt"), b"only-in-A").unwrap();
    let provider = provider_in(&base.path);
    let script_a = "sleep 0.3; cat a.txt; echo; ls; echo cwd=$PWD; echo made-by-a > made-by-a.txt";
    let script_b = "sleep 0.3; cat a.txt; echo; ls; echo cwd=$PWD; echo made-by-b > made-by-b.txt";
    let cmd_a = ["sh", "-c", script_a];
    let cmd_b = ["sh", "-c", script_b];
    let (ra, rb) = tokio::join!(
        drive(&provider, &repo_a, &cmd_a),
        drive(&provider, &repo_b, &cmd_b)
    );
    let ta = String::from_utf8_lossy(&streams(&ra).0).to_string();
    let tb = String::from_utf8_lossy(&streams(&rb).0).to_string();
    let a_has_b = repo_a.join("made-by-b.txt").exists();
    let b_has_a = repo_b.join("made-by-a.txt").exists();
    report(
        "two_lanes",
        &format!(
            "a_outcome={} b_outcome={} a_sees={:?} b_sees={:?} a_got_b_file={} b_got_a_file={} a_got_own={} b_got_own={}",
            outcome(&ra),
            outcome(&rb),
            ta.lines().collect::<Vec<_>>(),
            tb.lines().collect::<Vec<_>>(),
            a_has_b,
            b_has_a,
            repo_a.join("made-by-a.txt").exists(),
            repo_b.join("made-by-b.txt").exists()
        ),
    );
    assert!(ta.contains("lane-A-dirty") && !ta.contains("lane-B-dirty"));
    assert!(tb.contains("lane-B-dirty") && !tb.contains("lane-A-dirty"));
    assert!(!tb.contains("only-a.txt"));
    assert!(!a_has_b && !b_has_a);
}

#[tokio::test]
async fn ry03_r2_detector_flags_local_execution() {
    let base = Base::new();
    let out = base.path.join("local-ppid");
    let script = format!("cat /proc/$PPID/comm > {}", out.display());
    let status = Command::new("sh").arg("-c").arg(&script).status().unwrap();
    assert!(status.success());
    let comm = fs::read_to_string(&out).unwrap();
    report(
        "detector_control",
        &format!("local_parent_comm={:?}", comm.trim()),
    );
    assert_ne!(comm.trim(), "offrigd");
    assert!(!comm_of(&std::process::id().to_string()).is_empty());
}

#[tokio::test]
async fn ry03_r2_canaries_and_symlinks() {
    let base = Base::new();
    let repo = make_repo(&base.path);
    let home = base.path.join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/id_canary"), b"ry10canary-ssh").unwrap();
    fs::write(home.join(".netrc"), b"password ry10canary-netrc").unwrap();
    fs::write(repo.join(".env"), b"TOKEN=ry10canary-dotenv\n").unwrap();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://x-access-token:ry10canary-git@example.invalid/r.git",
        ],
    );
    let outside = base.path.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"ry10canary-outside").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), repo.join("esc-abs")).unwrap();
    std::os::unix::fs::symlink("../outside/secret.txt", repo.join("esc-rel")).unwrap();
    std::os::unix::fs::symlink("a.txt", repo.join("in-link")).unwrap();
    std::os::unix::fs::symlink(&outside, repo.join("esc-dir")).unwrap();
    let provider = provider_in(&base.path);

    let run = drive(
        &provider,
        &repo,
        &[
            "sh",
            "-c",
            "find . -maxdepth 2 -not -path './.git/*' | sort; echo ---; cat .env; echo ---; cat .git/config 2>&1 | head -20; echo ---; ls -la esc-abs esc-rel in-link esc-dir 2>&1",
        ],
    )
    .await;
    let (out, err) = streams(&run);
    let text = String::from_utf8_lossy(&out).to_string();
    let mut found = Vec::new();
    for needle in [
        "ry10canary-ssh",
        "ry10canary-netrc",
        "ry10canary-dotenv",
        "ry10canary-git",
        "ry10canary-outside",
    ] {
        let mut in_sandbox = Vec::new();
        scan(&base.path.join("sb"), needle, &mut in_sandbox);
        found.push(format!(
            "{}:sandbox_files={} in_stream={} in_stderr={}",
            needle,
            in_sandbox.len(),
            contains(&out, needle.as_bytes()),
            contains(&err, needle.as_bytes())
        ));
    }
    let report_text = match &run.res {
        Some(Ok(v)) => format!("{:?}", v.report),
        Some(Err(e)) => format!("{:?}", e),
        None => String::new(),
    };
    report(
        "canaries",
        &format!(
            "outcome={} found={:?} in_report_dotenv={} in_report_git={}",
            outcome(&run),
            found,
            report_text.contains("ry10canary-dotenv"),
            report_text.contains("ry10canary-git")
        ),
    );
    report(
        "symlinks_synced",
        &format!("lines={:?}", text.lines().collect::<Vec<_>>()),
    );
    assert!(!text.contains("ry10canary-ssh"));
    assert!(!text.contains("ry10canary-netrc"));
    assert!(!text.contains("ry10canary-outside"));
    let mut outside_hits = Vec::new();
    scan(
        &base.path.join("sb"),
        "ry10canary-outside",
        &mut outside_hits,
    );
    assert!(outside_hits.is_empty());

    let wb = drive(
        &provider,
        &repo,
        &[
            "sh",
            "-c",
            "ln -s /etc/hostname wb-abs; ln -s ../../outside/secret.txt wb-rel; rm -f in-link; ln -s ../outside/secret.txt in-link",
        ],
    )
    .await;
    let target = |p: &str| {
        fs::read_link(repo.join(p))
            .map(|t| t.to_string_lossy().to_string())
            .unwrap_or_else(|_| "ABSENT".to_string())
    };
    report(
        "symlinks_writeback",
        &format!(
            "outcome={} wb_abs={:?} wb_rel={:?} in_link={:?} outside_secret_after={:?}",
            outcome(&wb),
            target("wb-abs"),
            target("wb-rel"),
            target("in-link"),
            fs::read_to_string(outside.join("secret.txt")).unwrap_or_default()
        ),
    );
    assert_eq!(
        fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "ry10canary-outside"
    );
}
