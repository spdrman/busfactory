#![allow(clippy::disallowed_methods)]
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
        .chain(["--", "cargo", "test"]),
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
fn cache_key_names_the_key_697() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--cache-key", "feature-x"]), 0);
    assert_eq!(requests(&rig)[0]["cache_key"], "feature-x");
}

#[test]
fn pr_is_sugar_for_the_pr_key_and_records_the_number_and_repo_697() {
    let rig = rig();
    assert_eq!(
        submit(&rig, &["--pr", "12", "--repo", "spdrman/busfactory"]),
        0
    );
    let sent = &requests(&rig)[0];
    assert_eq!(
        sent["cache_key"],
        busfactory_depot_core::request::pr_key("spdrman/busfactory", 12)
    );
    assert_eq!(sent["pr"], 12);
    assert_eq!(sent["repo"], "spdrman/busfactory");
}

#[test]
fn a_pr_without_its_repo_does_not_parse_697() {
    assert!(DepotCli::try_parse_from(["depot", "submit", "--pr", "12", "--", "true"]).is_err());
}

#[test]
fn a_pr_with_a_different_key_or_a_repo_without_a_pr_is_refused_before_a_passenger_exists_697() {
    let rig = rig();
    assert_ne!(
        submit(
            &rig,
            &[
                "--pr",
                "12",
                "--repo",
                "spdrman/busfactory",
                "--cache-key",
                "other"
            ]
        ),
        0
    );
    assert_ne!(submit(&rig, &["--repo", "spdrman/busfactory"]), 0);
    assert_ne!(submit(&rig, &["--cache-key", "Bad Key"]), 0);
    assert!(requests(&rig).is_empty());
}

#[test]
fn a_submit_without_the_flags_sends_no_key_697() {
    let rig = rig();
    assert_eq!(submit(&rig, &[]), 0);
    assert!(requests(&rig)[0].get("cache_key").is_none());
}

#[test]
fn cache_reset_goes_with_a_key_and_is_refused_without_one_697() {
    let rig = rig();
    assert_eq!(
        submit(&rig, &["--cache-key", "feature-x", "--cache-reset"]),
        0
    );
    assert_eq!(requests(&rig)[0]["cache_reset"], true);
    assert_ne!(submit(&rig, &["--cache-reset"]), 0);
    assert_eq!(requests(&rig).len(), 1);
}

fn on_branch(rig: &Rig, branch: &str) {
    assert!(std::process::Command::new("git")
        .args(["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])
        .current_dir(rig.source.path())
        .status()
        .unwrap()
        .success());
}

fn with_branch_profile(rig: &mut Rig) {
    rig.config.profiles.insert(
        "ci".into(),
        serde_json::from_value(serde_json::json!({
            "cpu": "1",
            "memory": "1GiB",
            "execution_timeout_seconds": 600,
            "cache_key": "branch",
        }))
        .unwrap(),
    );
}

#[test]
fn a_branch_profile_keys_the_passenger_by_the_checked_out_branch_697() {
    let mut rig = rig();
    with_branch_profile(&mut rig);
    on_branch(&rig, "feature/x");
    assert_eq!(submit(&rig, &["--profile", "ci"]), 0);
    on_branch(&rig, "feature/y");
    assert_eq!(submit(&rig, &["--profile", "ci"]), 0);
    on_branch(&rig, "feature/x");
    assert_eq!(submit(&rig, &["--profile", "ci"]), 0);
    let sent = requests(&rig);
    let keys: Vec<_> = sent
        .iter()
        .map(|r| r["cache_key"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys.len(), 3, "{sent:?}");
    assert!(keys.iter().all(|k| k.contains("feature-")));
    assert_eq!(keys[0], keys[2]);
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn a_branch_profile_gives_way_to_an_explicit_key_697() {
    let mut rig = rig();
    with_branch_profile(&mut rig);
    on_branch(&rig, "feature/x");
    assert_eq!(submit(&rig, &["--profile", "ci", "--cache-key", "mine"]), 0);
    assert_eq!(requests(&rig)[0]["cache_key"], "mine");
}
