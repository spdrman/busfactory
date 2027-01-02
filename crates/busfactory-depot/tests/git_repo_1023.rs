use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::{list_lines, run_with};
use busfactory_depot_core::api::{ListPage, ListQuery};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("widgets");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}").unwrap();
    git(&root, &["init", "-q"]);
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![root.clone()];
    Rig {
        _dir: dir,
        root,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn submit(rig: &Rig) -> u8 {
    let workspace = rig.root.display().to_string();
    let cli = DepotCli::try_parse_from([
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
        "--",
        "cargo",
        "test",
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    let action: Action = cli.action.unwrap();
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

fn page(rig: &Rig) -> ListPage {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
}

#[test]
fn the_origin_remote_gives_the_short_repo_name_1023() {
    let rig = rig();
    git(
        &rig.root,
        &[
            "remote",
            "add",
            "origin",
            "https://x-access-token:s3cret@github.com/spdrman/widgets.git",
        ],
    );
    assert_eq!(submit(&rig), 0);
    let status = serde_json::to_value(&page(&rig).passengers[0]).unwrap();
    assert_eq!(status["git_repo"], "spdrman/widgets");
    assert!(!status.to_string().contains("s3cret"));
}

#[test]
fn without_a_remote_the_folder_name_stands_in_1023() {
    let rig = rig();
    assert_eq!(submit(&rig), 0);
    let status = serde_json::to_value(&page(&rig).passengers[0]).unwrap();
    assert_eq!(status["git_repo"], "widgets");
}

#[test]
fn the_queue_table_has_a_repo_column_1023() {
    let rig = rig();
    git(
        &rig.root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/spdrman/widgets.git",
        ],
    );
    assert_eq!(submit(&rig), 0);
    let lines = list_lines(&page(&rig));
    assert!(lines[0].contains("REPO"), "{}", lines[0]);
    assert!(lines[1].contains("spdrman/widgets"), "{}", lines[1]);
}

#[test]
fn a_reply_without_the_field_renders_a_blank_repo_1023() {
    let rig = rig();
    assert_eq!(submit(&rig), 0);
    let mut reply = serde_json::to_value(page(&rig)).unwrap();
    reply["passengers"][0]
        .as_object_mut()
        .unwrap()
        .remove("git_repo");
    let old: ListPage = serde_json::from_value(reply).unwrap();
    let lines = list_lines(&old);
    assert!(lines[0].contains("REPO"), "{}", lines[0]);
    assert!(lines.len() >= 2 && !lines[1].contains("None"), "{lines:?}");
}
