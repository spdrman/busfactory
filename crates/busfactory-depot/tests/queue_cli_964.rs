use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    Rig {
        source,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn submit(rig: &Rig, flags: &[&str]) -> u8 {
    let workspace = rig.source.path().display().to_string();
    let cli = DepotCli::try_parse_from(
        [
            "depot",
            "submit",
            "--image",
            "rust",
            "--cpu",
            "1",
            "--memory",
            "1GiB",
            "--workspace",
        ]
        .into_iter()
        .chain([workspace.as_str()])
        .chain(flags.iter().copied())
        .chain(["--", "bash", "-c", "true"]),
    )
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

fn requests(rig: &Rig) -> Vec<serde_json::Value> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
        .passengers
        .into_iter()
        .map(|j| serde_json::to_value(j.request).unwrap())
        .collect()
}

#[test]
fn queue_reaches_the_request_964() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--queue", "bench"]), 0);
    assert_eq!(requests(&rig)[0]["queue"], "bench");
}

#[test]
fn a_submit_without_the_flag_sends_no_queue_964() {
    let rig = rig();
    assert_eq!(submit(&rig, &[]), 0);
    assert!(requests(&rig)[0].get("queue").is_none());
}

#[test]
fn a_queue_that_is_not_a_plain_name_is_refused_before_sending_964() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--queue", "bench"]), 0);
    assert_ne!(submit(&rig, &["--queue", "Not A Name"]), 0);
    assert_eq!(requests(&rig).len(), 1);
}
