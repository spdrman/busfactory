//! #421: `busfactory depot` on a real terminal against a real coordinator and HTTP API over the
//! fake backend: the screen lists the fleet's bus and passenger, and leaving gives the terminal back
//! without touching the passenger.

#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_depot::auth::Tokens;
use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerState, ResourceRequest};

const TOKEN: &str = "alice-token-0123456789";

/// Ends the dashboard if an assertion failed before it was asked to quit.
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_screen_shows_a_real_fleet_and_leaving_restores_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "kestrel",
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
    let address = listener.local_addr().unwrap();
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: image,
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    runtime.spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    runtime.spawn(async move { coordinator.run().await });

    let home = busfactory_testkit::xdg_temp();
    let token = home.path().join("token");
    std::fs::write(&token, TOKEN).unwrap();
    let depot_toml = home.path().join("depot.toml");
    std::fs::write(
        &depot_toml,
        format!("[client]\nurl = \"http://{address}\"\ntoken_file = {token:?}\n"),
    )
    .unwrap();
    let client =
        HttpClient::connect(&DepotConfig::load(Some(depot_toml.as_path())).unwrap()).unwrap();
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["zanzibar".into()],
            profile: Some("lint".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let passenger = runtime.block_on(client.submit(&request)).unwrap().ticket_id;

    let master =
        rustix::pty::openpt(rustix::pty::OpenptFlags::RDWR | rustix::pty::OpenptFlags::NOCTTY)
            .unwrap();
    rustix::pty::grantpt(&master).unwrap();
    rustix::pty::unlockpt(&master).unwrap();
    let name = rustix::pty::ptsname(&master, Vec::new()).unwrap();
    let slave = std::fs::File::from(
        rustix::fs::open(
            name.to_str().unwrap(),
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY,
            rustix::fs::Mode::empty(),
        )
        .unwrap(),
    );
    // A new pseudo terminal has no size, so `stty` gives it one before the dashboard starts.
    let proj = home.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let mut command = Command::new("sh");
    command
        .args(["-c", "stty cols 120 rows 40 && exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_busfactory"))
        .args(["depot", "--config"])
        .arg(&depot_toml)
        .current_dir(&proj)
        .env("HOME", home.path())
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    for v in common::XDG {
        command.env_remove(v);
    }
    let mut child = Kill(command.spawn().unwrap());
    drop(command);

    let mut keys = std::fs::File::from(master);
    let screen = Arc::new(Mutex::new(Vec::new()));
    let (mut output, seen) = (keys.try_clone().unwrap(), screen.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = output.read(&mut buf) {
            seen.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });
    // Only what a frame changed is written, so each look is for a word that was not there before.
    let wait_for = |word: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let all = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
            if all.contains(word) {
                return;
            }
            assert!(Instant::now() < deadline, "no {word:?} on screen: {all:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    wait_for("kestrel");
    wait_for("zanzibar");
    keys.write_all(b"\r").unwrap();
    wait_for("leaving");
    // Back to the list, then out of the screen; each Escape alone, so it reads as the key.
    for _ in 0..2 {
        keys.write_all(b"\x1b").unwrap();
        std::thread::sleep(Duration::from_millis(500));
    }
    keys.write_all(b"\x03").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    keys.write_all(b"\x03").unwrap();
    wait_for("\x1b[?1049l");
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the dashboard did not quit");
        std::thread::sleep(Duration::from_millis(50));
    }

    let state = runtime.block_on(client.status(passenger)).unwrap().state;
    assert!(
        !matches!(
            state,
            PassengerState::CancelRequested | PassengerState::Cancelled
        ),
        "{state:?}"
    );
}
