use std::path::Path;

use busfactory_devq::cli::{Action, DevqCli, JobArgs, PlatformChoice};
use busfactory_devq::commands::run_with;
use busfactory_devq_core::api::ListQuery;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::{Arch, JobOutcome, JobState, OomEvidence, OutcomeKind, Platform};
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn parsed(args: &[&str]) -> Result<DevqCli, clap::Error> {
    DevqCli::try_parse_from(std::iter::once("devq").chain(args.iter().copied()))
}

#[test]
fn the_platform_flag_takes_amd64_arm64_or_any_and_nothing_else() {
    for (word, want) in [
        ("amd64", PlatformChoice::Amd64),
        ("arm64", PlatformChoice::Arm64),
        ("any", PlatformChoice::Any),
    ] {
        let cli = parsed(&["run", "--platform", word, "--", "cargo", "test"]).unwrap();
        let Some(Action::Run { job, .. }) = cli.action else {
            panic!("not a run")
        };
        assert_eq!(job.platform, Some(want));
    }
    assert!(parsed(&["run", "--platform", "riscv", "--", "x"]).is_err());
    let cli = parsed(&["submit", "--", "x"]).unwrap();
    let Some(Action::Submit(job)) = cli.action else {
        panic!("not a submit")
    };
    assert_eq!(job.platform, None);
}

struct Rig {
    source: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DevqConfig,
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
    let mut config = DevqConfig::default();
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{DIGEST}"),
                platform: Platform { arch },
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

fn job(rig: &Rig, platform: Option<PlatformChoice>, image: &str) -> JobArgs {
    JobArgs {
        image: Some(image.into()),
        platform,
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(rig.source.path().to_path_buf()),
        argv: vec!["cargo".into(), "test".into()],
        ..JobArgs::default()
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

fn jobs(rig: &Rig) -> Vec<busfactory_devq_core::JobStatus> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
        .jobs
}

#[test]
fn an_arm64_alias_is_submitted_for_arm64_without_any_flag() {
    let rig = rig();
    assert_eq!(
        execute(&rig, Action::Submit(job(&rig, None, "rust-arm64"))),
        0
    );
    let all = jobs(&rig);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].request.platform.arch, Arch::Arm64);
}

#[test]
fn the_flag_names_the_platform_and_a_clash_with_the_alias_is_refused_before_a_job_exists() {
    let rig = rig();
    assert_ne!(
        execute(
            &rig,
            Action::Submit(job(&rig, Some(PlatformChoice::Amd64), "rust-arm64"))
        ),
        0
    );
    assert!(jobs(&rig).is_empty());
    assert_eq!(
        execute(
            &rig,
            Action::Submit(job(&rig, Some(PlatformChoice::Arm64), "rust-arm64"))
        ),
        0
    );
}

#[test]
fn any_is_for_run_and_submit_refuses_it_without_making_a_job() {
    let rig = rig();
    assert_ne!(
        execute(
            &rig,
            Action::Submit(job(&rig, Some(PlatformChoice::Any), "rust"))
        ),
        0
    );
    assert!(jobs(&rig).is_empty());
}

fn drive(rig: &Rig, winner: Arch, outcome: JobState) {
    let started = std::time::Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    loop {
        let all = jobs(rig);
        if all.len() == 2 {
            let target = all
                .iter()
                .find(|j| j.request.platform.arch == winner)
                .unwrap()
                .id;
            settle(rig, target, outcome);
            drop(rt);
            return;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "the two jobs never appeared"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn run_with_any_fans_out_takes_the_first_success_and_cancels_the_other() {
    let rig = rig();
    let code = std::thread::scope(|s| {
        let driver = s.spawn(|| drive(&rig, Arch::Arm64, JobState::Succeeded));
        let code = execute(
            &rig,
            Action::Run {
                job: job(&rig, Some(PlatformChoice::Any), "rust"),
                cancel_on_interrupt: false,
            },
        );
        driver.join().unwrap();
        code
    });
    assert_eq!(code, 0);
    let all = jobs(&rig);
    let other = all
        .iter()
        .find(|j| j.request.platform.arch == Arch::Amd64)
        .unwrap();
    assert_eq!(other.state, JobState::CancelRequested);
    let won = all
        .iter()
        .find(|j| j.request.platform.arch == Arch::Arm64)
        .unwrap();
    assert_eq!(won.state, JobState::Succeeded);
}

#[test]
fn a_failure_on_one_architecture_does_not_end_the_run_while_the_other_may_still_succeed() {
    let rig = rig();
    let code = std::thread::scope(|s| {
        let driver = s.spawn(|| {
            drive(&rig, Arch::Amd64, JobState::Failed);
            std::thread::sleep(std::time::Duration::from_millis(600));
            let other = jobs(&rig)
                .into_iter()
                .find(|j| j.request.platform.arch == Arch::Arm64)
                .unwrap()
                .id;
            settle(&rig, other, JobState::Succeeded);
        });
        let code = execute(
            &rig,
            Action::Run {
                job: job(&rig, Some(PlatformChoice::Any), "rust"),
                cancel_on_interrupt: false,
            },
        );
        driver.join().unwrap();
        code
    });
    assert_eq!(code, 0);
}

fn settle(rig: &Rig, id: busfactory_devq_core::JobId, last: JobState) {
    for s in [JobState::Submitted, JobState::Running, JobState::Collecting] {
        rig.fake.set_state(id, s, None).unwrap();
    }
    let outcome = if last == JobState::Succeeded {
        OutcomeKind::Succeeded
    } else {
        OutcomeKind::CommandFailed
    };
    rig.fake
        .set_outcome(
            id,
            JobOutcome {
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
