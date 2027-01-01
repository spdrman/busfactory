use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use clap::Parser;

struct Rig {
    outer: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn rig() -> Rig {
    let outer = tempfile::tempdir().unwrap();
    std::fs::write(
        outer.path().join(".git"),
        "gitdir: /nonexistent/elsewhere\n",
    )
    .unwrap();
    let plain = outer.path().join("plain");
    std::fs::create_dir_all(plain.join("sub")).unwrap();
    for name in ["a", "b", "sub/c"] {
        std::fs::write(plain.join(name), name).unwrap();
    }
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!(
                "registry.local/depot-rust@sha256:{}",
                "0123456789abcdef".repeat(4)
            ),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![outer.path().to_path_buf()];
    Rig {
        outer,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn submit(rig: &Rig, flags: &[&str]) -> Result<u8, String> {
    let workspace = rig.outer.path().join("plain").display().to_string();
    let head = [
        "depot",
        "submit",
        "--image",
        "rust",
        "--cpu",
        "1",
        "--memory",
        "1GiB",
        "--workspace",
        workspace.as_str(),
    ];
    let args: Vec<&str> = head
        .into_iter()
        .chain(flags.iter().copied())
        .chain(["--", "cargo", "test"])
        .collect();
    let cli = DepotCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let action: Action = cli.action.unwrap();
    Ok(tokio::runtime::Builder::new_current_thread()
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
        }))
}

fn passengers(rig: &Rig) -> usize {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
        .passengers
        .len()
}

#[test]
fn a_plain_directory_rides_with_no_git_even_under_a_git_marker_nobody_can_read_876() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--no-git"]), Ok(0));
    assert_eq!(passengers(&rig), 1);
}

#[test]
fn without_the_flag_an_unreadable_git_marker_is_still_refused_876() {
    let rig = rig();
    assert_ne!(submit(&rig, &[]), Ok(0));
    assert_eq!(passengers(&rig), 0);
}
