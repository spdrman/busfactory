#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot::client::HttpClient;
use busfactory_depot::commands::stage_workspace;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::luggage::{pack, PackOptions};
use busfactory_depot_core::ErrorCode;
use rig::{rig_with, Rig};

fn client_config(rig: &Rig) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    config
}

fn tree_with(rig: &Rig, name: &str, files: &[(&str, usize)]) -> std::path::PathBuf {
    let tree = rig.dir.path().join(name);
    std::fs::create_dir_all(&tree).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&tree)
        .status()
        .unwrap()
        .success());
    for (path, bytes) in files {
        let data: Vec<u8> = (0..*bytes).map(|i| (i * 31 % 251) as u8).collect();
        std::fs::write(tree.join(path), data).unwrap();
    }
    tree
}

#[tokio::test]
async fn a_full_staging_queue_names_the_limit_and_its_value() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    let token = std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string();
    let hold = futures_util::stream::unfold(0u8, |sent| async move {
        if sent == 0 {
            Some((Ok::<_, std::io::Error>(vec![0u8]), 1))
        } else {
            tokio::time::sleep(Duration::from_secs(600)).await;
            None
        }
    });
    let held = tokio::spawn(
        rig.http
            .put(format!("{}/v1/luggage/{}", rig.url, "b".repeat(64)))
            .bearer_auth(token)
            .header("depot-protocol", "3")
            .body(reqwest::Body::wrap_stream(hold))
            .send(),
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    let tree = tree_with(&rig, "tree", &[("input", 64)]);
    let archive = rig.dir.path().join("a.tar.zst");
    let packed = pack(
        &tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
            no_git: false,
        },
    )
    .unwrap();
    let client = HttpClient::connect(&client_config(&rig)).unwrap();
    let refused = client.stage(&packed.manifest, &archive).await.unwrap_err();
    held.abort();

    assert_eq!(refused.code, ErrorCode::QuotaExceeded);
    assert!(
        refused.message.contains("max_concurrent_staging") && refused.message.contains('1'),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_luggage_over_the_limit_is_refused_before_it_is_sent_and_says_by_how_much() {
    let rig = rig_with(|_, _| {}).await;
    let tree = tree_with(&rig, "big", &[("one", 3000), ("two", 3000)]);
    let mut config = client_config(&rig);
    config.limits.max_luggage = "4KiB".into();
    config.client.workspace_roots = vec![tree.clone()];
    let client = HttpClient::connect(&config).unwrap();

    let refused = stage_workspace(&client, &config, tree).await.unwrap_err();

    let message = refused.message;
    assert!(message.contains("limits.max_luggage"), "{message}");
    assert!(message.contains("4096"), "{message}");
    assert!(message.contains("6000"), "{message}");
    assert!(message.contains("2 files"), "{message}");
    let staged = std::fs::read_dir(rig.dir.path().join("state").join("luggage"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(staged, 0);
}

#[tokio::test]
async fn the_coordinator_names_the_size_and_the_limit_when_an_upload_runs_over() {
    let rig = rig_with(|config, _| config.limits.max_luggage = "4KiB".into()).await;
    let tree = tree_with(&rig, "big", &[("one", 3000), ("two", 3000)]);
    let archive = rig.dir.path().join("big.tar.zst");
    let packed = pack(
        &tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
            no_git: false,
        },
    )
    .unwrap();
    let client = HttpClient::connect(&client_config(&rig)).unwrap();

    let refused = client.stage(&packed.manifest, &archive).await.unwrap_err();

    assert_eq!(refused.code, ErrorCode::PayloadTooLarge);
    let message = refused.message;
    assert!(message.contains("limits.max_luggage"), "{message}");
    assert!(message.contains("4096"), "{message}");
    assert!(message.contains("6000"), "{message}");
    assert!(message.contains("2 files"), "{message}");
}

#[tokio::test]
async fn client_exclude_keeps_build_output_out_of_the_luggage() {
    let rig = rig_with(|_, _| {}).await;
    let tree = tree_with(&rig, "app", &[("src.js", 100)]);
    std::fs::create_dir_all(tree.join("node_modules/dep")).unwrap();
    std::fs::write(tree.join("node_modules/dep/index.js"), vec![7u8; 5000]).unwrap();
    std::fs::create_dir_all(tree.join("test-results")).unwrap();
    std::fs::write(tree.join("test-results/trace.zip"), vec![9u8; 5000]).unwrap();
    let mut config = client_config(&rig);
    config.limits.max_luggage = "4KiB".into();
    config.client.workspace_roots = vec![tree.clone()];
    config.client.exclude = vec!["node_modules/".into(), "test-results/".into()];
    let client = HttpClient::connect(&config).unwrap();

    let digest = stage_workspace(&client, &config, tree).await.unwrap();

    assert!(rig.coordinator.has_luggage("local", &digest).unwrap());
}
