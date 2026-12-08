//! #414: the first `busfactory --devq` actions, run as processes. The pool is a real coordinator
//! and HTTP API over the fake backend, so only the containers are pretend.

#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aibus_devq::auth::Tokens;
use aibus_devq::coordinator::Coordinator;
use aibus_devq::server;
use aibus_devq_core::backend::service_name;
use aibus_devq_core::clock::FakeClock;
use aibus_devq_core::config::{DevqConfig, Image};
use aibus_devq_core::fake::FakeBackend;
use aibus_devq_core::{JobId, ResourceRequest};
use serde_json::Value;

const ALICE: &str = "alice-token-0123456789";
const BOB: &str = "bob-token-0123456789abc";

/// A client's home: its token and its config for the pool at `address`.
fn client(dir: &Path, name: &str, token: &str, address: &str) -> PathBuf {
    let home = dir.join(name);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("token"), token).unwrap();
    let config = format!(
        "[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"registry.local/devq@sha256:{}\"\n",
        home.join("token"),
        "a".repeat(64)
    );
    std::fs::write(home.join("devq.toml"), config).unwrap();
    home
}

fn command(home: &Path, args: &[&str]) -> std::process::Command {
    let mut c = common::command(home);
    c.env_remove("DEVQ_CONFIG")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .arg("--devq")
        .args(["--config".as_ref(), home.join("devq.toml").as_os_str()])
        .args(args);
    c
}

fn devq(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Exit 0 and one JSON document on stdout.
fn json(home: &Path, args: &[&str]) -> Value {
    let out = devq(home, args);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{args:?}: {}",
        text(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", text(&out.stdout)))
}

fn submit(home: &Path, extra: &[&str]) -> String {
    let mut args = vec![
        "submit",
        "--no-source",
        "--json",
        "--cpu",
        "2",
        "--memory",
        "1GiB",
    ];
    args.extend(extra);
    args.extend(["--", "echo", "hello"]);
    json(home, &args)["job_id"].as_str().unwrap().to_string()
}

fn state(home: &Path, job: &str) -> String {
    json(home, &["status", job, "--json"])["state"]
        .as_str()
        .unwrap()
        .to_string()
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn interrupt(child: &Child, signal: rustix::process::Signal) {
    let pid = rustix::process::Pid::from_child(child);
    rustix::process::kill_process(pid, signal).unwrap();
}

struct Pool {
    dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    alice: PathBuf,
    bob: PathBuf,
    _runtime: tokio::runtime::Runtime,
}

/// Two workers, of 2 and of 4 CPUs, and two clients that are not operators.
fn pool() -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, cpus) in [("small", 2), ("big", 4)] {
        backend.add_worker(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 8 << 30,
            },
        );
    }
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
        },
    );
    let tokens = dir.path().join("tokens.json");
    std::fs::write(
        &tokens,
        format!(
            r#"{{"tokens":[{{"principal":"alice","token":"{ALICE}"}},{{"principal":"bob","token":"{BOB}"}}]}}"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&tokens).unwrap();
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap().to_string();
    runtime.spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    runtime.spawn(async move { coordinator.run().await });
    Pool {
        alice: client(dir.path(), "alice", ALICE, &address),
        bob: client(dir.path(), "bob", BOB, &address),
        dir,
        backend,
        _runtime: runtime,
    }
}

fn service(job: &str) -> String {
    service_name("local", job.parse::<JobId>().unwrap(), 1)
}

#[test]
fn two_clients_queue_on_two_workers_and_jobs_run_as_capacity_frees() {
    let pool = pool();
    let (alice, bob) = (&pool.alice, &pool.bob);
    // 6 CPUs hold three of these five at once.
    let jobs: Vec<(&Path, String)> = [alice, bob, alice, bob, alice]
        .into_iter()
        .map(|who| (who.as_path(), submit(who, &[])))
        .collect();
    let states = || -> Vec<String> { jobs.iter().map(|(who, j)| state(who, j)).collect() };
    let count = |s: &[String], is: &str| s.iter().filter(|x| *x == is).count();
    until("three running and two pending", || {
        let s = states();
        count(&s, "running") == 3 && count(&s, "pending_capacity") == 2
    });

    // Each client sees its own jobs only.
    let listed = json(alice, &["list", "--json"]);
    assert_eq!(listed["jobs"].as_array().unwrap().len(), 3);
    let queued = json(bob, &["list", "--state", "pending_capacity", "--json"]);
    assert!(queued["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .all(|j| j["principal"] == "bob"));

    let workers = json(alice, &["workers", "--json"]);
    assert_eq!(workers["workers"].as_array().unwrap().len(), 2);
    assert_eq!(workers["backend_healthy"], true);

    // One ends, and a pending one starts without anybody asking again.
    let now = states();
    let first = now.iter().position(|s| s == "running").unwrap();
    pool.backend.finish(&service(&jobs[first].1), 0);
    until("a pending job to start", || {
        let s = states();
        count(&s, "succeeded") == 1 && count(&s, "running") == 3
    });

    // The command's own exit code comes through `wait`.
    let now = states();
    let failing = now.iter().position(|s| s == "running").unwrap();
    let (who, job) = &jobs[failing];
    pool.backend.finish(&service(job), 7);
    let out = devq(who, &["wait", job, "--timeout", "30s", "--json"]);
    assert_eq!(out.status.code(), Some(7), "{}", text(&out.stderr));
    let waited: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(waited["terminal"], true);
    assert_eq!(waited["job"]["attempt"]["outcome"]["command_exit_code"], 7);

    until("the rest to finish", || {
        for (_, job) in &jobs {
            pool.backend.finish(&service(job), 0);
        }
        let s = states();
        count(&s, "succeeded") == 4 && count(&s, "failed") == 1
    });
}

#[test]
fn giving_up_on_a_wait_and_ctrl_c_leave_the_job_running() {
    let pool = pool();
    let job = submit(&pool.alice, &[]);
    until("the job to run", || state(&pool.alice, &job) == "running");

    let out = devq(&pool.alice, &["wait", &job, "--timeout", "1s", "--json"]);
    assert_eq!(out.status.code(), Some(209), "{}", text(&out.stderr));
    let waited: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(waited["terminal"], false);

    let waiting = command(&pool.alice, &["wait", &job])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    interrupt(&waiting, rustix::process::Signal::INT);
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains(&job), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "");
    assert_eq!(state(&pool.alice, &job), "running");

    // Only `cancel` stops it.
    let cancelled = json(&pool.alice, &["cancel", &job, "--json"]);
    assert_eq!(cancelled["job_id"], job.as_str());
    let out = devq(&pool.alice, &["wait", &job, "--timeout", "30s"]);
    assert_eq!(out.status.code(), Some(203), "{}", text(&out.stderr));
}

#[test]
fn submit_repeats_safely_and_refusals_have_their_own_exit_codes() {
    let pool = pool();
    let alice = &pool.alice;
    let key = ["--idempotency-key", "build-1"];
    assert_eq!(submit(alice, &key), submit(alice, &key));

    // Plain output: the id alone on stdout, so `job=$(... submit ...)` works.
    let out = devq(
        alice,
        &[
            "submit",
            "--no-source",
            "--profile",
            "lint",
            "--",
            "echo",
            "\u{1b}[2J",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let id = text(&out.stdout);
    assert!(id.trim().parse::<JobId>().is_ok(), "{id:?}");
    // A command line never writes escape sequences to the terminal.
    for args in [&["list"][..], &["status", id.trim()]] {
        let shown = text(&devq(alice, args).stdout);
        assert!(
            shown.contains("echo") && !shown.contains('\u{1b}'),
            "{shown:?}"
        );
    }

    let refused = |home: &Path, args: &[&str], code: i32, error: &str| {
        let out = devq(home, args);
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(
            text(&out.stderr).contains(error),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(text(&out.stdout), "", "{args:?}");
    };
    refused(
        alice,
        &["submit", "--no-source", "--", "true"],
        201,
        "invalid_resource_request",
    );
    refused(
        alice,
        &[
            "submit",
            "--no-source",
            "--profile",
            "lint",
            "--image",
            "nope",
            "--",
            "true",
        ],
        201,
        "unknown_image_alias",
    );
    refused(
        alice,
        &[
            "submit",
            "--no-source",
            "--profile",
            "lint",
            "--env",
            "SECRET",
            "--",
            "true",
        ],
        201,
        "KEY=VALUE",
    );
    refused(
        alice,
        &[
            "submit",
            "--profile",
            "lint",
            "--workspace",
            ".",
            "--",
            "true",
        ],
        201,
        "workspace roots",
    );
    // Somebody else's job is not there to be seen or stopped.
    refused(
        &pool.bob,
        &["cancel", id.trim(), "--json"],
        202,
        "permission_denied",
    );
    let stranger = client(
        pool.dir.path(),
        "stranger",
        "no-such-token-000000",
        &address(alice),
    );
    refused(&stranger, &["list"], 202, "unauthenticated");
    let nobody = client(pool.dir.path(), "nobody", ALICE, "127.0.0.1:1");
    refused(&nobody, &["workers"], 202, "coordinator_unavailable");
    refused(
        &nobody,
        &[
            "submit",
            "--no-source",
            "--profile",
            "lint",
            "--idempotency-key",
            "k7",
            "--",
            "true",
        ],
        202,
        "--idempotency-key k7",
    );
}

/// The `IP:PORT` a client's config points at.
fn address(home: &Path) -> String {
    let config = std::fs::read_to_string(home.join("devq.toml")).unwrap();
    let rest = config.split_once("http://").unwrap().1;
    rest.split_once('"').unwrap().0.to_string()
}

/// `busfactory --devq serve` on a Docker that is not there.
struct Serve(Child);

impl Serve {
    fn start(home: &Path) -> Self {
        let mut child = command(home, &["serve"])
            .env_remove("XDG_RUNTIME_DIR")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("listening on"), "{line:?}");
        Self(child)
    }

    fn stop(mut self) {
        interrupt(&self.0, rustix::process::Signal::TERM);
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_restarted_coordinator_keeps_the_job_and_a_waiter_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");
    let home = client(dir.path(), "solo", "unused", &address);
    // One file for both sides: serve makes the token, the client reads it from the state directory.
    let state_dir = dir.path().join("state");
    let config = format!(
        "[server]\nlisten = \"{address}\"\nstate_dir = {state_dir:?}\n[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"registry.local/devq@sha256:{}\"\n",
        state_dir.join("client.token"),
        "a".repeat(64)
    );
    std::fs::write(home.join("devq.toml"), config).unwrap();

    let serve = Serve::start(&home);
    let job = submit(&home, &[]);
    // No manager: the job waits. Nothing runs it locally.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(state(&home, &job), "queued");
    let workers = devq(&home, &["workers"]);
    assert!(
        text(&workers.stderr).contains("manager cannot be asked"),
        "{}",
        text(&workers.stderr)
    );

    // `doctor` says what is wrong, on stdout, and fails.
    let doctor = common::command(&home)
        .env_remove("DEVQ_CONFIG")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .args(["--config".as_ref(), home.join("devq.toml").as_os_str()])
        .args(["--json", "doctor", "--devq"])
        .output()
        .unwrap();
    assert_eq!(doctor.status.code(), Some(205), "{}", text(&doctor.stderr));
    let report: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    let verdict = |name: &str| {
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["check"] == name)
            .unwrap_or_else(|| panic!("no {name} check: {report}"))["verdict"]
            .clone()
    };
    assert_eq!(report["ok"], false);
    assert_eq!(verdict("coordinator"), "ok");
    assert_eq!(verdict("manager"), "fail");
    assert_eq!(verdict("image rust"), "warn");

    let waiter = command(&home, &["wait", &job, "--timeout", "40s", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    serve.stop();
    std::thread::sleep(Duration::from_secs(2));
    let _serve = Serve::start(&home);
    assert_eq!(state(&home, &job), "queued");
    json(&home, &["cancel", &job, "--json"]);
    let out = waiter.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(203), "{}", text(&out.stderr));
}
