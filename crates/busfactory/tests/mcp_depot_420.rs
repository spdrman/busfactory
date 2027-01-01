//! #420: `busfactory mcp --depot` over real stdio, against a real coordinator and HTTP API over the
//! fake backend. The test plays the runner. The refusals of each tool are covered against the
//! in-memory fleet in `busfactory-mcp`'s `depot_tools_420`.

#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_depot::auth::Tokens;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::api::ParcelInfo;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::report::{FinalReport, LogChunk, LogStream, Termination, TRIP_ENV};
use busfactory_depot_core::{ResourceRequest, TicketId};
use busfactory_testkit::xdg_temp;
use common::mcp_client::{lines_that_are_not_json_rpc, mcp_command, McpClient, Protocol};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const TOKEN: &str = "alice-token-0123456789";

/// A client config in `home` for the coordinator at `address`.
fn client_config(home: &Path, address: &str, image: &str) -> PathBuf {
    let token = home.join("token");
    std::fs::write(&token, TOKEN).unwrap();
    let config = home.join("depot.toml");
    std::fs::write(
        &config,
        format!("[client]\nurl = \"http://{address}\"\ntoken_file = {token:?}\n[images.rust]\nreference = \"{image}\"\n"),
    )
    .unwrap();
    config
}

/// `busfactory mcp --depot` started in `project`.
fn depot_command(home: &Path, project: &Path, config: &Path) -> Command {
    let mut cmd = mcp_command(home, &["--depot", "--config", config.to_str().unwrap()]);
    cmd.env_remove("DEPOT_CONFIG").current_dir(project);
    cmd
}

fn ok(c: &mut McpClient, tool: &str, args: Value) -> Value {
    let reply = c.call(tool, args).expect(tool);
    assert_ne!(reply["isError"], true, "{tool}: {reply}");
    reply["structuredContent"].clone()
}

#[test]
fn a_driver_builds_its_own_worktree_and_reads_the_result() {
    let home = xdg_temp();
    let dir = home.path();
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
    let tokens = dir.join("tokens.json");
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
    config.server.state_dir = dir.join("state");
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

    // A worktree with a tracked file, an untracked one and a secret.
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(args)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    std::fs::write(work.join("tracked.txt"), "tracked").unwrap();
    git(&["add", "tracked.txt"]);
    std::fs::write(work.join("new.txt"), "untracked").unwrap();
    std::fs::write(work.join(".env"), "SECRET=1").unwrap();

    let config = client_config(dir, &address, &image);
    let mut c = McpClient::spawn(
        depot_command(dir, &work, &config),
        Protocol::V2026_07_28,
        dir,
    );
    let submit = json!({"workspace": ".", "argv": ["cargo", "test"], "profile": "lint", "image": "rust", "idempotency_key": "once"});
    let made = ok(&mut c, "depot_submit", submit.clone());
    assert_eq!(made["luggage"].as_str().unwrap().len(), 64, "{made}");
    let passenger = made["ticket_id"].as_str().unwrap().to_owned();
    // Sent again, it is the same passenger: the same tree gives the same luggage.
    let again = ok(&mut c, "depot_submit", submit);
    assert_eq!(again["ticket_id"], passenger.as_str());
    assert_eq!(again["deduplicated"], true);

    let name = service_name("local", passenger.parse::<TicketId>().unwrap(), 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    let spec = loop {
        if let Some(spec) = backend.spec(&name) {
            break spec;
        }
        assert!(Instant::now() < deadline, "no service");
        std::thread::sleep(Duration::from_millis(50));
    };
    let authorization = format!("Bearer {}", spec.secrets[0].data.as_ref().unwrap());
    let status = coordinator
        .runner(&spec.env[TRIP_ENV], Some(&authorization))
        .unwrap();
    let manifest = coordinator.runner_luggage(&status, "json").unwrap();
    let manifest: LuggageManifest =
        serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let paths: Vec<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["new.txt", "tracked.txt"]);

    assert_eq!(
        ok(
            &mut c,
            "depot_wait",
            json!({"ticket_id": passenger, "timeout_ms": 100})
        )["terminal"],
        false
    );

    coordinator
        .runner_logs(
            &status,
            &[LogChunk {
                seq: 1,
                stream: LogStream::Stdout,
                data: "1 test passed\n".into(),
                at_ms: 1,
            }],
        )
        .unwrap();
    let built = b"binary";
    let sha256: String = Sha256::digest(built)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let upload = dir.join("upload");
    std::fs::write(&upload, built).unwrap();
    coordinator
        .runner_parcel(&status, &sha256, &upload, built.len() as u64)
        .unwrap();
    coordinator
        .runner_report(
            &status,
            &FinalReport {
                ticket_id: status.id,
                trip_id: status.trip.id,
                termination: Termination::Exited,
                command_exit_code: Some(0),
                signal: None,
                started_at_ms: 1,
                finished_at_ms: 2,
                last_log_seq: 1,
                logs_truncated: false,
                parcels: vec![ParcelInfo {
                    id: "a0".into(),
                    name: "out/app.bin".into(),
                    size: built.len() as u64,
                    sha256: sha256.clone(),
                }],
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
    backend.finish(&name, 0);

    let waited = ok(
        &mut c,
        "depot_wait",
        json!({"ticket_id": passenger, "timeout_ms": 30000}),
    );
    assert_eq!(waited["terminal"], true, "{waited}");
    assert_eq!(waited["passenger"]["state"], "succeeded", "{waited}");
    let logs = ok(&mut c, "depot_logs", json!({"ticket_id": passenger}));
    assert_eq!(logs["chunks"][0]["data"], "1 test passed\n", "{logs}");
    let listed = ok(&mut c, "depot_parcels", json!({"ticket_id": passenger}));
    let parcel = &listed["parcels"][0];
    let saved = ok(
        &mut c,
        "depot_fetch_parcel",
        json!({"ticket_id": passenger, "parcel_id": parcel["id"], "destination": "app.bin"}),
    );
    assert_eq!(saved["sha256"], sha256.as_str());
    assert_eq!(std::fs::read(work.join("app.bin")).unwrap(), built);
    assert_eq!(
        ok(&mut c, "depot_buses", json!({}))["buses"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The command line sees the same passenger.
    let cli = common::command(dir)
        .env_remove("DEPOT_CONFIG")
        .args([
            "depot",
            "--config",
            config.to_str().unwrap(),
            "passengers",
            "--json",
        ])
        .output()
        .unwrap();
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["passengers"].as_array().unwrap().len(), 1, "{cli}");
    assert_eq!(cli["passengers"][0]["id"], waited["passenger"]["id"]);

    let (done, lines) = c.finish();
    assert_eq!(lines_that_are_not_json_rpc(&lines), Vec::<String>::new());
    assert!(done.status.success(), "{:?}\n{}", done.status, done.stderr);
}

#[test]
fn both_protocols_list_the_tools_and_an_unreachable_fleet_is_said_so() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        // Nothing listens on port 1.
        let config = client_config(home.path(), "127.0.0.1:1", "x");
        // The image is never read here, but the config has to parse.
        std::fs::write(
            &config,
            std::fs::read_to_string(&config)
                .unwrap()
                .split("[images")
                .next()
                .unwrap(),
        )
        .unwrap();
        let mut cmd = depot_command(home.path(), home.path(), &config);
        cmd.env("BUSFACTORY_LOG", "trace");
        let mut c = McpClient::spawn(cmd, p, home.path());
        if p == Protocol::V2025_11_25 {
            c.initialize_legacy().expect("initialize");
        }
        let tools = c.list_tools();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(
            names.contains(&"route_list"),
            "depot adds to the server: {names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| n.starts_with("depot_")).count(),
            11,
            "{names:?}"
        );

        let down = c
            .call("depot_passengers", json!({}))
            .expect("depot_passengers");
        assert_eq!(down["isError"], true, "{down}");
        assert!(
            down["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("coordinator_unavailable"),
            "{down}"
        );
        let bad = c
            .call("depot_wait", json!({"ticket_id": "x", "timeout_ms": 60000}))
            .unwrap_err();
        assert_eq!(bad.code, -32602);

        let (done, lines) = c.finish();
        assert_eq!(lines_that_are_not_json_rpc(&lines), Vec::<String>::new());
        assert!(done.status.success(), "{:?}\n{}", done.status, done.stderr);
        assert!(!done.stderr.contains(TOKEN), "the token reached the log");
    }
}

#[test]
fn without_the_flag_there_is_no_depot_tool() {
    let home = xdg_temp();
    let mut c = McpClient::v2026_07_28(home.path(), &[]);
    assert!(!c
        .list_tools()
        .iter()
        .any(|t| t["name"].as_str().unwrap().starts_with("depot_")));
}

#[test]
fn the_config_flag_names_the_depot_config_and_a_bad_one_stops_the_start() {
    let home = xdg_temp();
    let config = home.path().join("depot.toml");
    // A config with no token is #493: the server starts without the depot tools.
    std::fs::write(&config, "[client]\nnope = 1\n").unwrap();
    let out = common::busfactory(
        home.path(),
        &["mcp", "--depot", "--config", config.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(out.stdout.is_empty());
    assert!(
        common::stderr(&out).contains("nope"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn depot_control_adds_cancel_and_retry_and_the_instructions_say_what_is_on() {
    let home = xdg_temp();
    let config = client_config(home.path(), "127.0.0.1:1", "x");
    std::fs::write(
        &config,
        std::fs::read_to_string(&config)
            .unwrap()
            .split("[images")
            .next()
            .unwrap(),
    )
    .unwrap();
    for (extra, tools, said) in [
        (&[][..], 11, "depot_cancel and depot_retry are off"),
        (
            &["--allow", "depot-control"][..],
            13,
            "depot_cancel and depot_retry are on",
        ),
    ] {
        let mut cmd = depot_command(home.path(), home.path(), &config);
        cmd.args(extra);
        let mut c = McpClient::spawn(cmd, Protocol::V2025_11_25, home.path());
        let hello = c.initialize_legacy().expect("initialize");
        let text = hello["instructions"].as_str().unwrap();
        for part in [
            "read-only unless it was started with --allow flags or --depot",
            "sends the workspace to a bus fleet and runs a command there",
            said,
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let listed = c.list_tools();
        let depot = listed
            .iter()
            .filter(|t| t["name"].as_str().unwrap().starts_with("depot_"))
            .count();
        assert_eq!(depot, tools, "{extra:?}");
    }
}

#[test]
fn depot_control_without_depot_stops_the_start() {
    let home = xdg_temp();
    let out = common::busfactory(home.path(), &["mcp", "--allow", "depot-control"]);
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(out.stdout.is_empty());
    assert!(
        common::stderr(&out).contains("needs --depot"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn depot_is_stdio_only() {
    let home = xdg_temp();
    let out = common::busfactory(home.path(), &["mcp", "--depot", "--http", "127.0.0.1:0"]);
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(
        common::stderr(&out).contains("stdio"),
        "{}",
        common::stderr(&out)
    );
}
