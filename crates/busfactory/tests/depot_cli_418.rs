//! #418: `run`, `logs`, `parcels` and `retry` of `busfactory depot`, run as processes. The fleet
//! is a real coordinator and HTTP API over the fake backend, and the test plays the runner.

#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_depot::auth::Tokens;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::ParcelInfo;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::report::{FinalReport, LogChunk, LogStream, Termination, TRIP_ENV};
use busfactory_depot_core::{PassengerStatus, ResourceRequest, TicketId};
use serde_json::Value;
use sha2::{Digest, Sha256};

const TOKEN: &str = "alice-token-0123456789";

struct Fleet {
    dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
    /// The client's home: its token and config.
    home: PathBuf,
    runtime: tokio::runtime::Runtime,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 << 30,
        },
    );
    let image = format!("registry.local/depot@sha256:{}", "a".repeat(64));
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
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some(format!("http://{address}"));
    config.images.insert(
        "rust".into(),
        Image {
            reference: image.clone(),
            platform: Default::default(),
            toolchains: Vec::new(),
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
        home.join("depot.toml"),
        format!(
            "[client]\nurl = \"http://{address}\"\ntoken_file = {:?}\n[images.rust]\nreference = \"{image}\"\n",
            home.join("token")
        ),
    )
    .unwrap();
    Fleet {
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

impl Fleet {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = common::command(&self.home);
        c.env_remove("DEPOT_CONFIG")
            .arg("depot")
            .args([
                "--config".as_ref(),
                self.home.join("depot.toml").as_os_str(),
            ])
            .args(args);
        c
    }

    fn depot(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Exit 0 and one JSON document on stdout.
    fn json(&self, args: &[&str]) -> Value {
        let out = self.depot(args);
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
        let out = self.depot(args);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(201), "{args:?}: {stderr}");
        assert!(stderr.contains(error), "{args:?}: {stderr}");
        assert_eq!(text(&out.stdout), "", "{args:?}");
        stderr
    }

    fn passengers(&self) -> Vec<Value> {
        self.json(&["passengers", "--json"])["passengers"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn submit(&self) -> String {
        let reply = self.json(&["submit", "--json", "--profile", "lint", "--", "true"]);
        reply["ticket_id"].as_str().unwrap().to_string()
    }

    fn state(&self, passenger: &str) -> String {
        self.json(&["status", passenger, "--json"])["state"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The service of the passenger's trip, once it exists, and the passenger as the runner is told it.
    fn runner(&self, passenger: &str, trip: u32) -> (String, PassengerStatus) {
        let name = service_name("local", passenger.parse::<TicketId>().unwrap(), trip);
        let spec = until("a service", || self.backend.spec(&name));
        let authorization = format!("Bearer {}", spec.secrets[0].data.as_ref().unwrap());
        let status = self
            .coordinator
            .runner(&spec.env[TRIP_ENV], Some(&authorization))
            .unwrap();
        (name, status)
    }

    fn say(&self, passenger: &PassengerStatus, chunks: &[(LogStream, &str)], from: u64) {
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
        self.coordinator.runner_logs(passenger, &chunks).unwrap();
    }

    /// The runner's report, then the task ends as the engine sees it.
    fn end(&self, name: &str, passenger: &PassengerStatus, code: i32, files: &[(&str, &[u8])]) {
        let mut parcels = Vec::new();
        for (i, (path, bytes)) in files.iter().enumerate() {
            let sha256: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let upload = self.dir.path().join(format!("upload-{i}"));
            std::fs::write(&upload, bytes).unwrap();
            self.coordinator
                .runner_parcel(passenger, &sha256, &upload, bytes.len() as u64)
                .unwrap();
            parcels.push(ParcelInfo {
                id: format!("a{i}"),
                name: (*path).into(),
                size: bytes.len() as u64,
                sha256,
            });
        }
        let last_log_seq = 0;
        self.coordinator
            .runner_report(
                passenger,
                &FinalReport {
                    ticket_id: passenger.id,
                    trip_id: passenger.trip.id,
                    termination: Termination::Exited,
                    command_exit_code: Some(code),
                    signal: None,
                    started_at_ms: 1,
                    finished_at_ms: 2,
                    last_log_seq,
                    logs_truncated: false,
                    parcels,
                    parcel_counts: Vec::new(),
                    missing_parcels: Vec::new(),
                    oom_killed: false,
                    peak_memory_bytes: None,
                    peak_anon_bytes: None,
                    cpu_usec: None,
                    memory_stall_percent: None,
                    refault_bytes: None,
                    message: None,
                    collection_error: None,
                    cache: None,
                    keep: None,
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

fn only_passenger(fleet: &Fleet) -> String {
    until("the passenger", || {
        fleet
            .passengers()
            .first()
            .map(|j| j["id"].as_str().unwrap().to_string())
    })
}

#[test]
fn run_sends_the_worktree_follows_both_streams_and_exits_with_the_commands_code() {
    let fleet = fleet();
    let root = worktree(fleet.dir.path());
    let mut command = fleet.command(&[
        "run",
        "--profile",
        "unit-test",
        "--memory",
        "2GiB",
        "--require-parcel",
        "out/*.bin",
        "--",
        "cargo",
        "test",
    ]);
    command.current_dir(root.join("sub"));
    let child = piped(command);
    let passenger = only_passenger(&fleet);
    let (name, status) = fleet.runner(&passenger, 1);

    // The profile with the flag over it, from where the caller stood.
    assert_eq!(status.request.resources.memory_bytes, 2 << 30);
    assert_eq!(status.request.resources.nano_cpus, 2_000_000_000);
    assert_eq!(status.request.cwd, "sub");
    // The worktree as it is now, without the secret.
    let manifest = fleet.coordinator.runner_luggage(&status, "json").unwrap();
    let manifest: LuggageManifest =
        serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["sub/new.txt", "tracked.txt"]);

    fleet.say(
        &status,
        &[
            (LogStream::Stdout, "compiling\n"),
            (LogStream::Stderr, "warning: unused\n"),
            (LogStream::Stdout, "1 test failed\n"),
        ],
        1,
    );
    fleet.end(&name, &status, 3, &[("out/app.bin", b"binary")]);
    let out = child.wait_with_output().unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert_eq!(text(&out.stdout), "compiling\n1 test failed\n");
    assert!(stderr.contains("warning: unused\n"), "{stderr}");
    assert!(
        stderr.contains(&format!("depot: passenger {passenger}")),
        "{stderr}"
    );
    assert!(stderr.contains("left out 1 paths"), "{stderr}");
    assert!(stderr.contains(".env"), "{stderr}");

    // The same output again, later and from a cursor.
    let logs = fleet.depot(&["logs", &passenger]);
    assert_eq!(logs.status.code(), Some(0), "{}", text(&logs.stderr));
    assert_eq!(text(&logs.stdout), "compiling\n1 test failed\n");
    assert_eq!(text(&logs.stderr), "warning: unused\n");
    let rest = fleet.depot(&["logs", &passenger, "--follow", "--cursor", "2"]);
    assert_eq!(text(&rest.stdout), "1 test failed\n");
    let pages = fleet.depot(&["logs", &passenger, "--json"]);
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

    let listed = fleet.json(&["parcels", "list", &passenger, "--json"]);
    assert_eq!(listed["parcels"][0]["name"], "out/app.bin");
    let into = fleet.dir.path().join("fetched");
    let into_text = into.to_str().unwrap();
    fleet.refused(
        &[
            "parcels", "fetch", &passenger, "--output", into_text, "--parcel", "nope",
        ],
        "not_found",
    );
    let fetched = fleet.json(&[
        "parcels", "fetch", &passenger, "--output", into_text, "--json",
    ]);
    assert_eq!(fetched["fetched"][0]["size"], 6);
    assert_eq!(std::fs::read(into.join("out/app.bin")).unwrap(), b"binary");
    // Nothing already there is overwritten.
    fleet.refused(
        &["parcels", "fetch", &passenger, "--output", into_text],
        "already exists",
    );
}

#[test]
fn run_json_keeps_stdout_to_one_document_without_escape_sequences() {
    let fleet = fleet();
    let child = piped(fleet.command(&["run", "--json", "--profile", "lint", "--", "true"]));
    let passenger = only_passenger(&fleet);
    let (name, status) = fleet.runner(&passenger, 1);
    assert_eq!(status.request.luggage, None);
    fleet.say(
        &status,
        &[(LogStream::Stdout, "\u{1b}[31mred\u{1b}[0m\r\n")],
        1,
    );
    fleet.end(&name, &status, 0, &[]);
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(result["terminal"], true);
    assert_eq!(result["passenger"]["state"], "succeeded");
    assert_eq!(
        result["passenger"]["trip"]["outcome"]["command_exit_code"],
        0
    );
    assert!(stderr.contains("red"), "{stderr}");
    assert!(
        !stdout.contains('\u{1b}') && !stderr.contains('\u{1b}') && !stderr.contains('\r'),
        "{stdout:?} {stderr:?}"
    );
}

/// Starts `run`, waits until it follows and the task is up, then presses Ctrl-C.
fn interrupted(fleet: &Fleet, extra: &[&str]) -> (String, Option<i32>, String) {
    let mut args = vec!["run", "--profile", "lint"];
    args.extend(extra);
    args.extend(["--", "sleep", "600"]);
    let before = fleet.passengers().len();
    let mut child = piped(fleet.command(&args));
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let passenger = loop {
        let mut line = String::new();
        assert!(
            stderr.read_line(&mut line).unwrap() > 0,
            "no passenger was announced"
        );
        if let Some(passenger) = line.trim().strip_prefix("depot: passenger ") {
            break passenger.to_string();
        }
    };
    assert_eq!(fleet.passengers().len(), before + 1);
    until("running", || {
        (fleet.state(&passenger) == "running").then_some(())
    });
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    (passenger, child.wait().unwrap().code(), rest)
}

#[test]
fn ctrl_c_detaches_and_only_the_flag_cancels() {
    let fleet = fleet();
    let (passenger, code, stderr) = interrupted(&fleet, &[]);
    assert_eq!(code, Some(130), "{stderr}");
    assert!(stderr.contains("goes on"), "{stderr}");
    assert_eq!(fleet.state(&passenger), "running");

    let (passenger, code, stderr) = interrupted(&fleet, &["--cancel-on-interrupt"]);
    assert_eq!(code, Some(203), "{stderr}");
    assert_eq!(fleet.state(&passenger), "cancelled");
}

#[test]
fn retry_is_a_linked_trip_and_an_unknown_outcome_has_to_be_acknowledged() {
    let fleet = fleet();
    let passenger = fleet.submit();
    let (name, status) = fleet.runner(&passenger, 1);
    fleet.refused(&["retry", &passenger], "invalid_state");
    fleet.end(&name, &status, 1, &[]);
    until("failed", || {
        (fleet.state(&passenger) == "failed").then_some(())
    });
    let retried = fleet.json(&["retry", &passenger, "--json"]);
    assert_eq!(retried["ticket_id"], passenger.as_str());
    assert_eq!(retried["trip_number"], 2);
    assert_eq!(retried["previous_outcome_unknown"], false);

    // The second trip's service vanishes while it runs: nobody can say how it ended.
    let (name, _) = fleet.runner(&passenger, 2);
    until("running", || {
        (fleet.state(&passenger) == "running").then_some(())
    });
    fleet.runtime.block_on(fleet.backend.stop(&name)).unwrap();
    until("unknown", || {
        (fleet.state(&passenger) == "outcome_unknown").then_some(())
    });
    fleet.refused(&["retry", &passenger], "--acknowledge-unknown");
    // No automatic retry: it is still the second trip.
    assert_eq!(
        fleet.json(&["status", &passenger, "--json"])["trip"]["number"],
        2
    );
    let out = fleet.depot(&["retry", &passenger, "--acknowledge-unknown"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("trip 3"),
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
fn the_command_itself_is_what_it_was() {
    let fleet = fleet();
    let help = common::busfactory(&fleet.home, &["run", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        text(&help.stdout).contains("busfactory run"),
        "{}",
        text(&help.stdout)
    );
    assert!(!text(&help.stdout).contains("--cancel-on-interrupt"));
}
