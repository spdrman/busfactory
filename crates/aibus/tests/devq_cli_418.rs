//! #418: `run`, `logs`, `artifacts` and `retry` of `busfactory --devq`, run as processes. The pool
//! is a real coordinator and HTTP API over the fake backend, and the test plays the runner.

#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aibus_devq::auth::Tokens;
use aibus_devq::coordinator::Coordinator;
use aibus_devq::server;
use aibus_devq_core::api::ArtifactInfo;
use aibus_devq_core::backend::{service_name, Backend};
use aibus_devq_core::clock::FakeClock;
use aibus_devq_core::config::{DevqConfig, Image};
use aibus_devq_core::fake::FakeBackend;
use aibus_devq_core::report::{FinalReport, LogChunk, LogStream, Termination, ATTEMPT_ENV};
use aibus_devq_core::snapshot::SnapshotManifest;
use aibus_devq_core::{JobId, JobStatus, ResourceRequest};
use serde_json::Value;
use sha2::{Digest, Sha256};

const TOKEN: &str = "alice-token-0123456789";

struct Pool {
    dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    /// The client's home: its token and config.
    home: PathBuf,
    runtime: tokio::runtime::Runtime,
}

fn pool() -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 << 30,
        },
    );
    let image = format!("registry.local/devq@sha256:{}", "a".repeat(64));
    let tokens = dir.path().join("tokens.json");
    std::fs::write(
        &tokens,
        format!(r#"{{"tokens":[{{"principal":"alice","token":"{TOKEN}"}}]}}"#),
    )
    .unwrap();
    std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&tokens).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.worker_url = Some(format!("http://{address}"));
    config.images.insert(
        "rust".into(),
        Image {
            reference: image.clone(),
            platform: Default::default(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    runtime.spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let running = coordinator.clone();
    runtime.spawn(async move { running.run().await });
    let home = dir.path().join("alice");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("token"), TOKEN).unwrap();
    std::fs::write(
        home.join("devq.toml"),
        format!(
            "[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"{image}\"\n",
            home.join("token")
        ),
    )
    .unwrap();
    Pool {
        dir,
        backend,
        coordinator,
        home,
        runtime,
    }
}

fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = ready() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A git worktree with a tracked file, an untracked one in a subdirectory and a secret.
fn worktree(at: &Path) -> PathBuf {
    let root = at.join("work");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join("tracked.txt"), "tracked").unwrap();
    git(&["add", "tracked.txt"]);
    std::fs::write(root.join("sub/new.txt"), "untracked").unwrap();
    std::fs::write(root.join(".env"), "SECRET=1").unwrap();
    root
}

impl Pool {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = common::command(&self.home);
        c.env_remove("DEVQ_CONFIG")
            .arg("--devq")
            .args(["--config".as_ref(), self.home.join("devq.toml").as_os_str()])
            .args(args);
        c
    }

    fn devq(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Exit 0 and one JSON document on stdout.
    fn json(&self, args: &[&str]) -> Value {
        let out = self.devq(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&out.stderr)
        );
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", text(&out.stdout)))
    }

    fn refused(&self, args: &[&str], error: &str) -> String {
        let out = self.devq(args);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(201), "{args:?}: {stderr}");
        assert!(stderr.contains(error), "{args:?}: {stderr}");
        assert_eq!(text(&out.stdout), "", "{args:?}");
        stderr
    }

    fn jobs(&self) -> Vec<Value> {
        self.json(&["list", "--json"])["jobs"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn submit(&self) -> String {
        let reply = self.json(&[
            "submit",
            "--no-source",
            "--json",
            "--profile",
            "lint",
            "--",
            "true",
        ]);
        reply["job_id"].as_str().unwrap().to_string()
    }

    fn state(&self, job: &str) -> String {
        self.json(&["status", job, "--json"])["state"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The service of the job's attempt, once it exists, and the job as the runner is told it.
    fn runner(&self, job: &str, attempt: u32) -> (String, JobStatus) {
        let name = service_name("local", job.parse::<JobId>().unwrap(), attempt);
        let spec = until("a service", || self.backend.spec(&name));
        let authorization = format!("Bearer {}", spec.secrets[0].data.as_ref().unwrap());
        let status = self
            .coordinator
            .runner(&spec.env[ATTEMPT_ENV], Some(&authorization))
            .unwrap();
        (name, status)
    }

    fn say(&self, job: &JobStatus, chunks: &[(LogStream, &str)], from: u64) {
        let chunks: Vec<LogChunk> = chunks
            .iter()
            .zip(from..)
            .map(|(&(stream, data), seq)| LogChunk {
                seq,
                stream,
                data: data.into(),
                at_ms: 1,
            })
            .collect();
        self.coordinator.runner_logs(job, &chunks).unwrap();
    }

    /// The runner's report, then the task ends as the engine sees it.
    fn end(&self, name: &str, job: &JobStatus, code: i32, files: &[(&str, &[u8])]) {
        let mut artifacts = Vec::new();
        for (i, (path, bytes)) in files.iter().enumerate() {
            let sha256: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let upload = self.dir.path().join(format!("upload-{i}"));
            std::fs::write(&upload, bytes).unwrap();
            self.coordinator
                .runner_artifact(job, &sha256, &upload, bytes.len() as u64)
                .unwrap();
            artifacts.push(ArtifactInfo {
                id: format!("a{i}"),
                name: (*path).into(),
                size: bytes.len() as u64,
                sha256,
            });
        }
        let last_log_seq = 0;
        self.coordinator
            .runner_report(
                job,
                &FinalReport {
                    job_id: job.id,
                    attempt_id: job.attempt.id,
                    termination: Termination::Exited,
                    command_exit_code: Some(code),
                    signal: None,
                    started_at_ms: 1,
                    finished_at_ms: 2,
                    last_log_seq,
                    logs_truncated: false,
                    artifacts,
                    missing_artifacts: Vec::new(),
                    oom_killed: false,
                    message: None,
                    collection_error: None,
                },
            )
            .unwrap();
        self.backend.finish(name, code);
    }
}

fn piped(mut command: Command) -> Child {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn only_job(pool: &Pool) -> String {
    until("the job", || {
        pool.jobs()
            .first()
            .map(|j| j["id"].as_str().unwrap().to_string())
    })
}

#[test]
fn run_sends_the_worktree_follows_both_streams_and_exits_with_the_commands_code() {
    let pool = pool();
    let root = worktree(pool.dir.path());
    let mut command = pool.command(&[
        "run",
        "--profile",
        "unit-test",
        "--memory",
        "2GiB",
        "--require-artifact",
        "out/*.bin",
        "--",
        "cargo",
        "test",
    ]);
    command.current_dir(root.join("sub"));
    let child = piped(command);
    let job = only_job(&pool);
    let (name, status) = pool.runner(&job, 1);

    // The profile with the flag over it, from where the caller stood.
    assert_eq!(status.request.resources.memory_bytes, 2 << 30);
    assert_eq!(status.request.resources.nano_cpus, 2_000_000_000);
    assert_eq!(status.request.cwd, "sub");
    // The worktree as it is now, without the secret.
    let manifest = pool.coordinator.runner_snapshot(&status, "json").unwrap();
    let manifest: SnapshotManifest =
        serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["sub/new.txt", "tracked.txt"]);

    pool.say(
        &status,
        &[
            (LogStream::Stdout, "compiling\n"),
            (LogStream::Stderr, "warning: unused\n"),
            (LogStream::Stdout, "1 test failed\n"),
        ],
        1,
    );
    pool.end(&name, &status, 3, &[("out/app.bin", b"binary")]);
    let out = child.wait_with_output().unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert_eq!(text(&out.stdout), "compiling\n1 test failed\n");
    assert!(stderr.contains("warning: unused\n"), "{stderr}");
    assert!(stderr.contains(&format!("devq: job {job}")), "{stderr}");
    assert!(
        stderr.contains("left out of the snapshot: .env"),
        "{stderr}"
    );

    // The same output again, later and from a cursor.
    let logs = pool.devq(&["logs", &job]);
    assert_eq!(logs.status.code(), Some(0), "{}", text(&logs.stderr));
    assert_eq!(text(&logs.stdout), "compiling\n1 test failed\n");
    assert_eq!(text(&logs.stderr), "warning: unused\n");
    let rest = pool.devq(&["logs", &job, "--follow", "--cursor", "2"]);
    assert_eq!(text(&rest.stdout), "1 test failed\n");
    let pages = pool.devq(&["logs", &job, "--json"]);
    let pages: Vec<Value> = text(&pages.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(pages.last().unwrap()["eof"], true);
    let chunks: usize = pages
        .iter()
        .map(|p| p["chunks"].as_array().unwrap().len())
        .sum();
    assert_eq!(chunks, 3);

    let listed = pool.json(&["artifacts", "list", &job, "--json"]);
    assert_eq!(listed["artifacts"][0]["name"], "out/app.bin");
    let into = pool.dir.path().join("fetched");
    let into_text = into.to_str().unwrap();
    pool.refused(
        &[
            "artifacts",
            "fetch",
            &job,
            "--output",
            into_text,
            "--artifact",
            "nope",
        ],
        "not_found",
    );
    let fetched = pool.json(&["artifacts", "fetch", &job, "--output", into_text, "--json"]);
    assert_eq!(fetched["fetched"][0]["size"], 6);
    assert_eq!(std::fs::read(into.join("out/app.bin")).unwrap(), b"binary");
    // Nothing already there is overwritten.
    pool.refused(
        &["artifacts", "fetch", &job, "--output", into_text],
        "already exists",
    );
}

#[test]
fn run_json_keeps_stdout_to_one_document_without_escape_sequences() {
    let pool = pool();
    let child = piped(pool.command(&[
        "run",
        "--no-source",
        "--json",
        "--profile",
        "lint",
        "--",
        "true",
    ]));
    let job = only_job(&pool);
    let (name, status) = pool.runner(&job, 1);
    assert_eq!(status.request.snapshot, None);
    pool.say(
        &status,
        &[(LogStream::Stdout, "\u{1b}[31mred\u{1b}[0m\r\n")],
        1,
    );
    pool.end(&name, &status, 0, &[]);
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(result["terminal"], true);
    assert_eq!(result["job"]["state"], "succeeded");
    assert_eq!(result["job"]["attempt"]["outcome"]["command_exit_code"], 0);
    assert!(stderr.contains("red"), "{stderr}");
    assert!(
        !stdout.contains('\u{1b}') && !stderr.contains('\u{1b}') && !stderr.contains('\r'),
        "{stdout:?} {stderr:?}"
    );
}

/// Starts `run`, waits until it follows and the task is up, then presses Ctrl-C.
fn interrupted(pool: &Pool, extra: &[&str]) -> (String, Option<i32>, String) {
    let mut args = vec!["run", "--no-source", "--profile", "lint"];
    args.extend(extra);
    args.extend(["--", "sleep", "600"]);
    let before = pool.jobs().len();
    let mut child = piped(pool.command(&args));
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let job = line.trim().strip_prefix("devq: job ").unwrap().to_string();
    assert_eq!(pool.jobs().len(), before + 1);
    until("running", || (pool.state(&job) == "running").then_some(()));
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    (job, child.wait().unwrap().code(), rest)
}

#[test]
fn ctrl_c_detaches_and_only_the_flag_cancels() {
    let pool = pool();
    let (job, code, stderr) = interrupted(&pool, &[]);
    assert_eq!(code, Some(130), "{stderr}");
    assert!(stderr.contains("goes on"), "{stderr}");
    assert_eq!(pool.state(&job), "running");

    let (job, code, stderr) = interrupted(&pool, &["--cancel-on-interrupt"]);
    assert_eq!(code, Some(203), "{stderr}");
    assert_eq!(pool.state(&job), "cancelled");
}

#[test]
fn retry_is_a_linked_attempt_and_an_unknown_outcome_has_to_be_acknowledged() {
    let pool = pool();
    let job = pool.submit();
    let (name, status) = pool.runner(&job, 1);
    pool.refused(&["retry", &job], "invalid_state");
    pool.end(&name, &status, 1, &[]);
    until("failed", || (pool.state(&job) == "failed").then_some(()));
    let retried = pool.json(&["retry", &job, "--json"]);
    assert_eq!(retried["job_id"], job.as_str());
    assert_eq!(retried["attempt_number"], 2);
    assert_eq!(retried["previous_outcome_unknown"], false);

    // The second attempt's service vanishes while it runs: nobody can say how it ended.
    let (name, _) = pool.runner(&job, 2);
    until("running", || (pool.state(&job) == "running").then_some(()));
    pool.runtime.block_on(pool.backend.remove(&name)).unwrap();
    until("unknown", || {
        (pool.state(&job) == "outcome_unknown").then_some(())
    });
    pool.refused(&["retry", &job], "--acknowledge-unknown");
    // No automatic retry: it is still the second attempt.
    assert_eq!(
        pool.json(&["status", &job, "--json"])["attempt"]["number"],
        2
    );
    let out = pool.devq(&["retry", &job, "--acknowledge-unknown"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("attempt 3"),
        "{}",
        text(&out.stdout)
    );
    assert!(
        text(&out.stderr).contains("warning"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn source_comes_from_an_allowed_directory_or_not_at_all() {
    let pool = pool();
    let root = worktree(pool.dir.path());
    let root_text = root.to_str().unwrap();
    let submit = ["submit", "--json", "--profile", "lint"];
    let with =
        |extra: &[&'static str]| -> Vec<&str> { submit.iter().chain(extra).copied().collect() };
    // `home/proj` is no git worktree.
    pool.refused(&with(&["--", "true"]), "--no-source");
    let mut outside = with(&["--workspace"]);
    outside.extend([root_text, "--", "true"]);
    pool.refused(&outside, "workspace roots");
    assert!(pool.jobs().is_empty());

    let config = std::fs::read_to_string(pool.home.join("devq.toml")).unwrap();
    let config = config.replace(
        "[client]\n",
        &format!("[client]\nworkspace_roots = [{root_text:?}]\n"),
    );
    std::fs::write(pool.home.join("devq.toml"), config).unwrap();
    let job = pool.json(&outside)["job_id"].as_str().unwrap().to_string();
    let status = pool.json(&["status", &job, "--json"]);
    assert_eq!(status["request"]["cwd"], ".");
    assert_eq!(status["request"]["snapshot"].as_str().unwrap().len(), 64);
}

#[test]
fn the_command_itself_is_what_it_was() {
    let pool = pool();
    let help = common::aibus(&pool.home, &["run", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        text(&help.stdout).contains("busfactory run"),
        "{}",
        text(&help.stdout)
    );
    assert!(!text(&help.stdout).contains("--cancel-on-interrupt"));
}
