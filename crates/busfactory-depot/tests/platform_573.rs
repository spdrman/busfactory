#![allow(clippy::disallowed_methods)]
use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli, PassengerArgs, PlatformChoice};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    Arch, OomEvidence, OutcomeKind, PassengerOutcome, PassengerState, Platform,
};
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn parsed(args: &[&str]) -> Result<DepotCli, clap::Error> {
    DepotCli::try_parse_from(std::iter::once("depot").chain(args.iter().copied()))
}

#[test]
fn the_platform_flag_takes_amd64_arm64_or_any_and_nothing_else() {
    for (word, want) in [
        ("amd64", PlatformChoice::Amd64),
        ("arm64", PlatformChoice::Arm64),
        ("any", PlatformChoice::Any),
    ] {
        let cli = parsed(&["run", "--platform", word, "--", "cargo", "test"]).unwrap();
        let Some(Action::Run { passenger, .. }) = cli.action else {
            panic!("not a run")
        };
        assert_eq!(passenger.platform, Some(want));
    }
    assert!(parsed(&["run", "--platform", "riscv", "--", "x"]).is_err());
    let cli = parsed(&["submit", "--", "x"]).unwrap();
    let Some(Action::Submit(passenger)) = cli.action else {
        panic!("not a submit")
    };
    assert_eq!(passenger.platform, None);
}

struct Rig {
    source: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn rig() -> Rig {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let mut config = DepotConfig::default();
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    Rig {
        source,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn passenger(rig: &Rig, platform: Option<PlatformChoice>, image: &str) -> PassengerArgs {
    PassengerArgs {
        image: Some(image.into()),
        platform,
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(rig.source.path().to_path_buf()),
        argv: vec!["cargo".into(), "test".into()],
        ..PassengerArgs::default()
    }
}

fn execute(rig: &Rig, action: Action) -> u8 {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let run = run_with(
                action,
                &rig.config,
                &rig.fake,
                false,
                Path::new(rig.sessions.path()),
            );
            tokio::time::timeout(std::time::Duration::from_secs(20), run)
                .await
                .unwrap_or(250)
        })
}

fn passengers(rig: &Rig) -> Vec<busfactory_depot_core::PassengerStatus> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
        .passengers
}

#[test]
fn the_flag_names_the_platform_and_a_clash_with_the_alias_is_refused_before_a_passenger_exists() {
    let rig = rig();
    assert_ne!(
        execute(
            &rig,
            Action::Submit(passenger(&rig, Some(PlatformChoice::Amd64), "rust-arm64"))
        ),
        0
    );
    assert!(passengers(&rig).is_empty());
    assert_eq!(
        execute(
            &rig,
            Action::Submit(passenger(&rig, Some(PlatformChoice::Arm64), "rust-arm64"))
        ),
        0
    );
}

#[test]
fn any_works_for_submit_and_makes_one_passenger_with_both_images() {
    let rig = rig();
    assert_eq!(
        execute(
            &rig,
            Action::Submit(passenger(&rig, Some(PlatformChoice::Any), "rust"))
        ),
        0
    );
    let all = passengers(&rig);
    assert_eq!(all.len(), 1);
    let images: Vec<&str> = all[0]
        .request
        .alternatives
        .iter()
        .map(|a| a.image.as_str())
        .collect();
    assert_eq!(images, ["rust", "rust-arm64"]);
}

fn settle_the_only_passenger(rig: &Rig, outcome: PassengerState) {
    let started = std::time::Instant::now();
    loop {
        let all = passengers(rig);
        if let [only] = all.as_slice() {
            settle(rig, only.id, outcome);
            return;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "the passenger never appeared"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn run_any(rig: &Rig, outcome: PassengerState) -> u8 {
    std::thread::scope(|s| {
        let driver = s.spawn(|| settle_the_only_passenger(rig, outcome));
        let code = execute(
            rig,
            Action::Run {
                passenger: passenger(rig, Some(PlatformChoice::Any), "rust"),
                cancel_on_interrupt: false,
            },
        );
        driver.join().unwrap();
        code
    })
}

#[test]
fn run_with_any_makes_one_passenger_and_returns_its_outcome() {
    let rig = rig();
    assert_eq!(run_any(&rig, PassengerState::Succeeded), 0);
    let all = passengers(&rig);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].state, PassengerState::Succeeded);
}

#[test]
fn a_red_command_under_any_ends_the_run_red_and_makes_no_second_passenger() {
    let rig = rig();
    assert_ne!(run_any(&rig, PassengerState::Failed), 0);
    let all = passengers(&rig);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].state, PassengerState::Failed);
}

fn settle(rig: &Rig, id: busfactory_depot_core::TicketId, last: PassengerState) {
    for s in [
        PassengerState::Submitted,
        PassengerState::Running,
        PassengerState::Collecting,
    ] {
        rig.fake.set_state(id, s, None).unwrap();
    }
    let outcome = if last == PassengerState::Succeeded {
        OutcomeKind::Succeeded
    } else {
        OutcomeKind::CommandFailed
    };
    rig.fake
        .set_outcome(
            id,
            PassengerOutcome {
                outcome,
                command_exit_code: Some(0),
                error_code: None,
                message: None,
                oom: OomEvidence::default(),
            },
        )
        .unwrap();
    rig.fake.set_state(id, last, None).unwrap();
}
