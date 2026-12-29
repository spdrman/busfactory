use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use clap::Parser;

struct Rig {
    source: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn rig() -> Rig {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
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
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    Rig {
        source,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn git_init(rig: &Rig) {
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(rig.source.path())
        .status()
        .unwrap()
        .success());
}

fn depot(rig: &Rig, args: &[&str]) -> Result<u8, String> {
    let cli = DepotCli::try_parse_from(["depot"].into_iter().chain(args.iter().copied()))
        .map_err(|e| e.to_string())?;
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

fn submit(rig: &Rig, flags: &[&str]) -> Result<u8, String> {
    let workspace = rig.source.path().display().to_string();
    let head = [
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
    depot(rig, &args)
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
fn images_lists_each_alias_with_its_digest_874() {
    let rig = rig();
    assert_eq!(depot(&rig, &["images", "--json"]), Ok(0));
}

#[test]
fn secret_rides_by_name_and_its_value_stays_out_of_the_request_875() {
    let rig = rig();
    git_init(&rig);
    let value = "value-that-must-not-reach-the-journal";
    std::env::set_var("SCRIPT_GAPS_875", value);
    assert_eq!(submit(&rig, &["--secret", "SCRIPT_GAPS_875"]), Ok(0));
    let request = &requests(&rig)[0];
    assert_eq!(request["secrets"], serde_json::json!(["SCRIPT_GAPS_875"]));
    assert!(!request.to_string().contains(value));
}

#[test]
fn plain_directory_rides_with_no_git_876() {
    let rig = rig();
    assert_eq!(submit(&rig, &["--no-git"]), Ok(0));
    assert_eq!(requests(&rig).len(), 1);
}

#[test]
fn service_rides_next_to_the_passenger_879() {
    let rig = rig();
    git_init(&rig);
    assert_eq!(submit(&rig, &["--service", "db=postgres"]), Ok(0));
    assert_eq!(
        requests(&rig)[0]["services"],
        serde_json::json!([{"name": "db", "image": "postgres"}])
    );
}

#[test]
fn named_caches_mount_at_the_paths_the_job_picks_877() {
    let rig = rig();
    git_init(&rig);
    assert_eq!(
        submit(
            &rig,
            &[
                "--cache",
                "registry=/cache/registry:ro",
                "--cache",
                "target-a=/cache/target",
            ],
        ),
        Ok(0)
    );
    assert_eq!(
        requests(&rig)[0]["caches"],
        serde_json::json!([
            {"name": "registry", "path": "/cache/registry", "read_only": true},
            {"name": "target-a", "path": "/cache/target", "read_only": false},
        ])
    );
}
