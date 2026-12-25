//! #414: the first `busfactory depot` actions, run as processes. The fleet is a real coordinator
//! and HTTP API over the fake backend, so only the containers are pretend.

#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_depot::auth::Tokens;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{ResourceRequest, TicketId};
use serde_json::Value;

const ALICE: &str = "alice-token-0123456789";
const BOB: &str = "bob-token-0123456789abc";

/// A client's home: its token and its config for the fleet at `address`.
fn client(dir: &Path, name: &str, token: &str, address: &str) -> PathBuf {
    let home = dir.join(name);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("token"), token).unwrap();
    let config = format!(
        "[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"registry.local/depot@sha256:{}\"\n",
        home.join("token"),
        "a".repeat(64)
    );
    std::fs::write(home.join("depot.toml"), config).unwrap();
    home
}

fn command(home: &Path, args: &[&str]) -> std::process::Command {
    let mut c = common::command(home);
    c.env_remove("DEPOT_CONFIG")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .arg("depot")
        .args(["--config".as_ref(), home.join("depot.toml").as_os_str()])
        .args(args);
    c
}

fn depot(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Exit 0 and one JSON document on stdout.
fn json(home: &Path, args: &[&str]) -> Value {
    let out = depot(home, args);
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
    let mut args = vec!["submit", "--json", "--cpu", "2", "--memory", "1GiB"];
    args.extend(extra);
    args.extend(["--", "echo", "hello"]);
    json(home, &args)["ticket_id"].as_str().unwrap().to_string()
}

fn state(home: &Path, passenger: &str) -> String {
    json(home, &["status", passenger, "--json"])["state"]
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

struct Fleet {
    dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    alice: PathBuf,
    bob: PathBuf,
    _runtime: tokio::runtime::Runtime,
}

/// Two buses, of 2 and of 4 CPUs, and two clients that are not operators.
fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, cpus) in [("small", 2), ("big", 4)] {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 8 << 30,
            },
        );
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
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
    Fleet {
        alice: client(dir.path(), "alice", ALICE, &address),
        bob: client(dir.path(), "bob", BOB, &address),
        dir,
        backend,
        _runtime: runtime,
    }
}

fn service(passenger: &str) -> String {
    service_name("local", passenger.parse::<TicketId>().unwrap(), 1)
}

#[test]
fn two_clients_queue_on_two_buses_and_passengers_run_as_capacity_frees() {
    let fleet = fleet();
    let (alice, bob) = (&fleet.alice, &fleet.bob);
    // 6 CPUs hold three of these five at once.
    let passengers: Vec<(&Path, String)> = [alice, bob, alice, bob, alice]
        .into_iter()
        .map(|who| (who.as_path(), submit(who, &[])))
        .collect();
    let states = || -> Vec<String> { passengers.iter().map(|(who, j)| state(who, j)).collect() };
    let count = |s: &[String], is: &str| s.iter().filter(|x| *x == is).count();
    until("three running and two queued", || {
        let s = states();
        count(&s, "running") == 3 && count(&s, "queued") == 2
    });

    // Each client sees its own passengers only.
    let listed = json(alice, &["passengers", "--json"]);
    assert_eq!(listed["passengers"].as_array().unwrap().len(), 3);
    let queued = json(bob, &["passengers", "--state", "queued", "--json"]);
    assert!(queued["passengers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|j| j["principal"] == "bob"));

    let buses = json(alice, &["buses", "--json"]);
    assert_eq!(buses["buses"].as_array().unwrap().len(), 2);
    assert_eq!(buses["backend_healthy"], true);

    // One ends, and a pending one starts without anybody asking again.
    let now = states();
    let first = now.iter().position(|s| s == "running").unwrap();
    fleet.backend.finish(&service(&passengers[first].1), 0);
    until("a pending passenger to start", || {
        let s = states();
        count(&s, "succeeded") == 1 && count(&s, "running") == 3
    });

    // The command's own exit code comes through `wait`.
    let now = states();
    let failing = now.iter().position(|s| s == "running").unwrap();
    let (who, passenger) = &passengers[failing];
    fleet.backend.finish(&service(passenger), 7);
    let out = depot(who, &["wait", passenger, "--timeout", "30s", "--json"]);
    assert_eq!(out.status.code(), Some(7), "{}", text(&out.stderr));
    let waited: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(waited["terminal"], true);
    assert_eq!(
        waited["passenger"]["trip"]["outcome"]["command_exit_code"],
        7
    );

    until("the rest to finish", || {
        for (_, passenger) in &passengers {
            fleet.backend.finish(&service(passenger), 0);
        }
        let s = states();
        count(&s, "succeeded") == 4 && count(&s, "failed") == 1
    });
}

#[test]
fn giving_up_on_a_wait_and_ctrl_c_leave_the_passenger_running() {
    let fleet = fleet();
    let passenger = submit(&fleet.alice, &[]);
    until("the passenger to run", || {
        state(&fleet.alice, &passenger) == "running"
    });

    let out = depot(
        &fleet.alice,
        &["wait", &passenger, "--timeout", "1s", "--json"],
    );
    assert_eq!(out.status.code(), Some(209), "{}", text(&out.stderr));
    let waited: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(waited["terminal"], false);

    let waiting = command(&fleet.alice, &["wait", &passenger])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    interrupt(&waiting, rustix::process::Signal::INT);
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains(&passenger),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(text(&out.stdout), "");
    assert_eq!(state(&fleet.alice, &passenger), "running");

    // Only `cancel` stops it.
    let cancelled = json(&fleet.alice, &["cancel", &passenger, "--json"]);
    assert_eq!(cancelled["ticket_id"], passenger.as_str());
    let out = depot(&fleet.alice, &["wait", &passenger, "--timeout", "30s"]);
    assert_eq!(out.status.code(), Some(203), "{}", text(&out.stderr));
}

#[test]
fn submit_repeats_safely_and_refusals_have_their_own_exit_codes() {
    let fleet = fleet();
    let alice = &fleet.alice;
    let key = ["--idempotency-key", "build-1"];
    assert_eq!(submit(alice, &key), submit(alice, &key));

    // Plain output: the id alone on stdout, so `passenger=$(... submit ...)` works.
    let out = depot(
        alice,
        &["submit", "--profile", "lint", "--", "echo", "\u{1b}[2J"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let id = text(&out.stdout);
    assert!(id.trim().parse::<TicketId>().is_ok(), "{id:?}");
    // A command line never writes escape sequences to the terminal.
    for args in [&["passengers"][..], &["status", id.trim()]] {
        let shown = text(&depot(alice, args).stdout);
        assert!(
            shown.contains("echo") && !shown.contains('\u{1b}'),
            "{shown:?}"
        );
    }

    let refused = |home: &Path, args: &[&str], code: i32, error: &str| {
        let out = depot(home, args);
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
        &["submit", "--", "true"],
        201,
        "invalid_resource_request",
    );
    refused(
        alice,
        &[
            "submit",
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
        202,
        "outside the workspace roots",
    );
    // Somebody else's passenger is not there to be seen or stopped.
    refused(
        &fleet.bob,
        &["cancel", id.trim(), "--json"],
        202,
        "permission_denied",
    );
    let stranger = client(
        fleet.dir.path(),
        "stranger",
        "no-such-token-000000",
        &address(alice),
    );
    refused(&stranger, &["passengers"], 202, "unauthenticated");
    let nobody = client(fleet.dir.path(), "nobody", ALICE, "127.0.0.1:1");
    refused(&nobody, &["buses"], 202, "coordinator_unavailable");
    refused(
        &nobody,
        &[
            "submit",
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
    let config = std::fs::read_to_string(home.join("depot.toml")).unwrap();
    let rest = config.split_once("http://").unwrap().1;
    rest.split_once('"').unwrap().0.to_string()
}

/// `busfactory depot serve` on a Docker that is not there.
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
fn a_restarted_coordinator_keeps_the_passenger_and_a_waiter_reconnects() {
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
        "[server]\nlisten = \"{address}\"\nstate_dir = {state_dir:?}\n[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"registry.local/depot@sha256:{}\"\n",
        state_dir.join("client.token"),
        "a".repeat(64)
    );
    std::fs::write(home.join("depot.toml"), config).unwrap();

    let serve = Serve::start(&home);
    let passenger = submit(&home, &[]);
    // No manager: the passenger waits. Nothing runs it locally.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(state(&home, &passenger), "queued");
    let buses = depot(&home, &["buses"]);
    assert!(
        text(&buses.stderr).contains("manager cannot be asked"),
        "{}",
        text(&buses.stderr)
    );

    // `doctor` says what is wrong, on stdout, and fails.
    let doctor = common::command(&home)
        .env_remove("DEPOT_CONFIG")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .args(["--config".as_ref(), home.join("depot.toml").as_os_str()])
        .args(["--json", "doctor", "--depot"])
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

    let waiter = command(&home, &["wait", &passenger, "--timeout", "40s", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    serve.stop();
    std::thread::sleep(Duration::from_secs(2));
    let _serve = Serve::start(&home);
    assert_eq!(state(&home, &passenger), "queued");
    json(&home, &["cancel", &passenger, "--json"]);
    let out = waiter.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(203), "{}", text(&out.stderr));
}
