#![allow(clippy::disallowed_methods)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use busfactory_control::{private_dir, runtime_dir, Endpoint, Link};
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::Redactor;
use busfactory_depot::cli::{Action, PassengerArgs, RegisterMode};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::fake_client::FakeClient;
use serde_json::json;
use tokio::sync::mpsc;

type Seen = Arc<Mutex<Vec<serde_json::Value>>>;

struct Rig {
    _run: tempfile::TempDir,
    _rt: tokio::runtime::Runtime,
    dir: PathBuf,
    source: tempfile::TempDir,
    seen: Seen,
    endpoint: Option<Endpoint>,
}

static STDOUT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn rig(live: bool) -> Rig {
    rig_with(live, false)
}

fn rig_with(live: bool, fail_register: bool) -> Rig {
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    private_dir(&dir).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let seen: Seen = Arc::default();
    let endpoint = live.then(|| {
        let id = "01JCJ5520000000000000000AA";
        let info = json!({"id": id, "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-14T10:00:00Z"});
        let mut ep = Endpoint::open(&dir, id, &info).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let log = seen.clone();
        rt.spawn(async move {
            while let Some(event) = rx.recv().await {
                if let Remote::Call { ask, reply, .. } = event {
                    if let Ask::DepotRegister { ticket, trip, submitter, profile, argv, workspace } = &ask {
                        log.lock().unwrap().push(json!({
                            "ticket": ticket, "trip": trip, "submitter": submitter,
                            "profile": profile, "argv": argv, "workspace": workspace
                        }));
                    }
                    let answer = match (&ask, fail_register) {
                        (Ask::DepotRegister { .. }, true) => Err("the session lost the passenger".to_owned()),
                        _ => Ok(json!({"registered": true})),
                    };
                    let _ = reply.send(answer);
                }
            }
        });
        {
            let _in = rt.enter();
            ep.serve(tx, Redactor::new()).unwrap();
        }
        ep
    });
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    Rig {
        _run: run,
        _rt: rt,
        dir,
        source,
        seen,
        endpoint,
    }
}

fn client(rig: &Rig) -> (FakeClient, busfactory_depot_core::config::DepotConfig) {
    let mut config = busfactory_depot_core::config::DepotConfig::default();
    config.images.insert(
        "rust".into(),
        busfactory_depot_core::config::Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![rig.source.path().to_path_buf()];
    (FakeClient::new(config.clone()), config)
}

fn passenger(rig: &Rig, mode: Option<RegisterMode>) -> PassengerArgs {
    PassengerArgs {
        image: Some("rust".into()),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(rig.source.path().to_path_buf()),
        register: mode,
        driver: Some("claude-a".into()),
        argv: vec!["cargo".into(), "test".into()],
        ..PassengerArgs::default()
    }
}

fn submit(rig: &Rig, mode: Option<RegisterMode>, json: bool) -> (u8, FakeClient) {
    let _held = STDOUT.lock().unwrap_or_else(|e| e.into_inner());
    let (fake, config) = client(rig);
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(
            Action::Submit(passenger(rig, mode)),
            &config,
            &fake,
            json,
            &rig.dir,
        ));
    (code, fake)
}

fn passengers(fake: &FakeClient) -> usize {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(fake.list(&ListQuery::default()))
        .unwrap()
        .passengers
        .len()
}

#[test]
fn j552_a_submit_with_register_tells_the_session_what_it_submitted() {
    let rig = rig(true);
    let (code, fake) = submit(&rig, Some(RegisterMode::Required), false);
    assert_eq!(code, 0);
    assert_eq!(passengers(&fake), 1);
    let seen = rig.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0]["submitter"], "claude-a");
    assert_eq!(seen[0]["argv"], json!(["cargo", "test"]));
    assert!(!seen[0]["ticket"].as_str().unwrap().is_empty());
    assert!(!seen[0]["trip"].as_str().unwrap().is_empty());
    assert!(seen[0]["workspace"]
        .as_str()
        .unwrap()
        .contains(rig.source.path().file_name().unwrap().to_str().unwrap()));
}

#[test]
fn j552_a_submit_without_register_does_not_touch_the_session() {
    let rig = rig(true);
    let (code, fake) = submit(&rig, None, false);
    assert_eq!(code, 0);
    assert_eq!(passengers(&fake), 1);
    assert!(rig.seen.lock().unwrap().is_empty());
}

#[test]
fn j552_no_live_session_stops_before_anything_is_submitted_with_its_own_code() {
    let rig = rig(false);
    let (code, fake) = submit(&rig, Some(RegisterMode::Required), false);
    assert_eq!(code, busfactory_depot_core::outcome::exit::NO_SESSION);
    assert_eq!(passengers(&fake), 0);
}

#[test]
fn j552_a_session_held_by_another_client_stops_before_anything_is_submitted_with_its_own_code() {
    let rig = rig(true);
    let other = Link::new(rig.dir.clone(), None);
    busfactory_mcp::SessionLink::call(&other, "editor", json!({"op": "transcript", "limit": 1}))
        .unwrap();
    let (code, fake) = submit(&rig, Some(RegisterMode::Required), false);
    assert_eq!(code, busfactory_depot_core::outcome::exit::SESSION_BUSY);
    assert_eq!(passengers(&fake), 0);
    assert!(rig.seen.lock().unwrap().is_empty());
}

#[test]
fn j552_a_refused_token_stops_before_anything_is_submitted_with_its_own_code() {
    let rig = rig(true);
    let token = rig.endpoint.as_ref().unwrap().token_file();
    std::fs::write(&token, "0".repeat(64)).unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (code, fake) = submit(&rig, Some(RegisterMode::Required), false);
    assert_eq!(code, busfactory_depot_core::outcome::exit::SESSION_REFUSED);
    assert_eq!(passengers(&fake), 0);
}

#[test]
fn j552_the_three_failures_have_three_different_codes() {
    use busfactory_depot_core::outcome::exit::*;
    let codes = [NO_SESSION, SESSION_BUSY, SESSION_REFUSED];
    for (i, a) in codes.iter().enumerate() {
        assert!(![0, 130, 201, 202, 203, 204, 205, 206, 207, 208, 209].contains(a));
        for b in &codes[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn j552_register_optional_submits_anyway_when_there_is_no_session() {
    let rig = rig(false);
    let (code, fake) = submit(&rig, Some(RegisterMode::Optional), false);
    assert_eq!(code, 0);
    assert_eq!(passengers(&fake), 1);
}

#[test]
fn j552_register_optional_registers_when_there_is_a_session() {
    let rig = rig(true);
    let (code, fake) = submit(&rig, Some(RegisterMode::Optional), false);
    assert_eq!(code, 0);
    assert_eq!(passengers(&fake), 1);
    assert_eq!(rig.seen.lock().unwrap().len(), 1);
}

#[test]
fn j552_json_carries_a_registered_field_next_to_the_reply() {
    let reply = json!({"ticket_id": "j1", "deduplicated": false});
    let told = busfactory_depot::register::with_registered(&reply, true);
    assert_eq!(told["registered"], true);
    assert_eq!(told["ticket_id"], "j1");
    let skipped = busfactory_depot::register::with_registered(&reply, false);
    assert_eq!(skipped["registered"], false);
}

#[test]
fn j552_register_and_session_parse_on_run_and_submit() {
    for verb in ["run", "submit"] {
        let cli = busfactory_depot::cli::parse(
            [
                "--json",
                verb,
                "--register",
                "--session",
                "abc",
                "--",
                "true",
            ]
            .map(std::ffi::OsString::from),
        );
        let passenger = match cli.action.unwrap() {
            Action::Run { passenger, .. } | Action::Submit(passenger) => passenger,
            other => panic!("{other:?}"),
        };
        assert_eq!(passenger.register, Some(RegisterMode::Required));
        assert_eq!(passenger.session.as_deref(), Some("abc"));
        let cli = busfactory_depot::cli::parse(
            [verb, "--register=optional", "--", "true"].map(std::ffi::OsString::from),
        );
        let passenger = match cli.action.unwrap() {
            Action::Run { passenger, .. } | Action::Submit(passenger) => passenger,
            other => panic!("{other:?}"),
        };
        assert_eq!(passenger.register, Some(RegisterMode::Optional));
    }
}

fn free_for(rig: &Rig, client: &str) -> bool {
    (0..60).any(|_| {
        let other = Link::new(rig.dir.clone(), None);
        let taken = busfactory_mcp::SessionLink::call(
            &other,
            client,
            json!({"op": "transcript", "limit": 1}),
        )
        .is_ok();
        if !taken {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        taken
    })
}

#[test]
fn j552_the_check_before_the_submit_leaves_the_session_free_for_other_clients() {
    let rig = rig(true);
    let pending = busfactory_depot::register::before(
        &passenger(&rig, Some(RegisterMode::Required)),
        &rig.dir,
    )
    .unwrap();
    assert!(
        free_for(&rig, "claude-b"),
        "the check still holds the session"
    );
    drop(pending);
}

#[test]
fn j552_a_register_leaves_the_session_free_while_the_passenger_goes_on() {
    let rig = rig(true);
    let pending = busfactory_depot::register::before(
        &passenger(&rig, Some(RegisterMode::Required)),
        &rig.dir,
    )
    .unwrap();
    let reply: busfactory_depot_core::api::SubmitResponse = serde_json::from_value(json!({
        "ticket_id": "019a0000-0000-7000-8000-000000000001",
        "trip_id": "019b0000-0000-7000-8000-000000000001",
        "state": "queued",
        "luggage": null,
        "deduplicated": false
    }))
    .unwrap();
    assert_eq!(pending.after(&reply, "/work/app"), Ok(true));
    assert_eq!(rig.seen.lock().unwrap().len(), 1);
    assert!(
        free_for(&rig, "claude-b"),
        "the register still holds the session"
    );
}

#[test]
fn j552_a_register_waits_for_its_own_check_to_be_gone_from_the_session() {
    let rig = rig(true);
    let pending = busfactory_depot::register::before(
        &passenger(&rig, Some(RegisterMode::Required)),
        &rig.dir,
    )
    .unwrap();
    assert!(free_for(&rig, "busfactory-depot"));
    let lingering = Link::new(rig.dir.clone(), None);
    let held = (0..60).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        busfactory_mcp::SessionLink::call(
            &lingering,
            "busfactory-depot",
            json!({"op": "transcript", "limit": 1}),
        )
        .is_ok()
    });
    assert!(held);
    let gone = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(lingering);
    });
    let reply: busfactory_depot_core::api::SubmitResponse = serde_json::from_value(json!({
        "ticket_id": "019a0000-0000-7000-8000-000000000001",
        "trip_id": "019b0000-0000-7000-8000-000000000001",
        "state": "queued",
        "luggage": null,
        "deduplicated": false
    }))
    .unwrap();
    assert_eq!(pending.after(&reply, "/work/app"), Ok(true));
    assert_eq!(rig.seen.lock().unwrap().len(), 1);
    gone.join().unwrap();
}

#[test]
fn j552_a_session_with_another_register_in_flight_is_busy() {
    let rig = rig(true);
    let other = Link::new(rig.dir.clone(), None);
    busfactory_mcp::SessionLink::call(
        &other,
        "busfactory-depot",
        json!({"op": "transcript", "limit": 1}),
    )
    .unwrap();
    let (code, fake) = submit(&rig, Some(RegisterMode::Required), false);
    assert_eq!(code, busfactory_depot_core::outcome::exit::SESSION_BUSY);
    assert_eq!(passengers(&fake), 0);
}

#[test]
fn j552_the_help_of_each_flag_is_its_own() {
    use clap::CommandFactory;
    let cli = busfactory_depot::cli::DepotCli::command();
    for verb in ["run", "submit"] {
        let sub = cli.find_subcommand(verb).unwrap();
        let help = |id: &str| {
            sub.get_arguments()
                .find(|a| a.get_id() == id)
                .and_then(|a| a.get_help())
                .map(ToString::to_string)
                .unwrap_or_default()
        };
        assert!(
            help("argv").contains("The command, after"),
            "{verb} argv: {}",
            help("argv")
        );
        assert!(
            help("register").contains("busfactory session"),
            "{verb} register: {}",
            help("register")
        );
        assert!(
            help("session").contains("--register"),
            "{verb} session: {}",
            help("session")
        );
    }
}

fn printed(rig: &Rig, action: Action) -> (u8, String) {
    let _held = STDOUT.lock().unwrap_or_else(|e| e.into_inner());
    let (fake, config) = client(rig);
    let file = tempfile::NamedTempFile::new().unwrap();
    let saved = rustix::io::dup(rustix::stdio::stdout()).unwrap();
    rustix::stdio::dup2_stdout(&file).unwrap();
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(action, &config, &fake, true, &rig.dir));
    rustix::stdio::dup2_stdout(&saved).unwrap();
    (code, std::fs::read_to_string(file.path()).unwrap())
}

#[test]
fn j552_submit_json_after_a_failed_register_is_still_json_with_registered_false() {
    let rig = rig_with(true, true);
    let (code, out) = printed(
        &rig,
        Action::Submit(passenger(&rig, Some(RegisterMode::Required))),
    );
    assert_eq!(code, busfactory_depot_core::outcome::exit::SESSION_REFUSED);
    let line = out
        .lines()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("no json on stdout: {out:?}"));
    let body: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(body["registered"], false, "{body}");
    assert!(
        body["ticket_id"].as_str().is_some_and(|id| !id.is_empty()),
        "{body}"
    );
}

#[test]
fn j552_run_json_after_a_failed_register_is_still_json_with_registered_false() {
    let rig = rig_with(true, true);
    let action = Action::Run {
        passenger: passenger(&rig, Some(RegisterMode::Required)),
        cancel_on_interrupt: false,
    };
    let (code, out) = printed(&rig, action);
    assert_eq!(code, busfactory_depot_core::outcome::exit::SESSION_REFUSED);
    let line = out
        .lines()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("no json on stdout: {out:?}"));
    let body: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(body["registered"], false, "{body}");
    assert!(
        body["ticket_id"].as_str().is_some_and(|id| !id.is_empty()),
        "{body}"
    );
}
