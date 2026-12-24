use std::path::Path;

use busfactory_devq::cli::{Action, DevqCli};
use busfactory_devq::commands::run_with;
use busfactory_devq_core::api::ListQuery;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake_client::FakeClient;
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{DIGEST}"),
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
    let cli = DevqCli::try_parse_from(
        [
            "devq", "submit", "--image", "rust", "--cpu", "1", "--memory", "1GiB", "--workspace",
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
        .jobs
        .into_iter()
        .map(|j| serde_json::to_value(j.request).unwrap())
        .collect()
}

#[test]
fn class_names_the_kind_of_job_738() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--class", "lint"]), 0);
    assert_eq!(requests(&rig)[0]["class"], "lint");
}

#[test]
fn a_class_that_is_not_a_plain_name_is_refused_738() {
    let rig = rig();
    assert_ne!(submit(&rig, &["--class", "Not A Name"]), 0);
    assert!(requests(&rig).is_empty());
}

#[test]
fn a_submit_without_the_flag_sends_no_class_738() {
    let rig = rig();
    assert_eq!(submit(&rig, &[]), 0);
    assert!(requests(&rig)[0].get("class").is_none());
}
