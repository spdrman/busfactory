#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::client::HttpClient;
use busfactory_depot::commands::run_with;
use busfactory_depot::doctor::examine;
use busfactory_depot_core::config::{DepotConfig, Profile};
use busfactory_depot_core::outcome::exit;
use clap::Parser;
use rig::{rig, Rig};

fn client_config(rig: &Rig) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    config
}

fn token(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string()
}

fn profile_using(alias: &str) -> Profile {
    Profile {
        cpu: "1".into(),
        memory: "1GiB".into(),
        execution_timeout_seconds: 60,
        image: Some(alias.into()),
        reserve_memory: None,
        requires: Vec::new(),
        caches: Vec::new(),
        disk: None,
        gpus: 0,
        retries: 0,
        cache_key: None,
        platform: None,
        estimate: None,
        disk_use: Default::default(),
        queue: None,
    }
}

async fn report(config: &DepotConfig) -> Vec<serde_json::Value> {
    let report = serde_json::to_value(examine(config).await).unwrap();
    report["checks"].as_array().unwrap().clone()
}

fn check<'a>(checks: &'a [serde_json::Value], name: &str) -> Option<&'a serde_json::Value> {
    checks.iter().find(|c| c["check"] == name)
}

#[tokio::test]
async fn the_coordinator_lists_the_images_it_approves() {
    let rig = rig().await;
    let reply = rig
        .http
        .get(format!("{}/v1/images", rig.url))
        .bearer_auth(token(&rig))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap();
    let rust = &body["images"]["rust"];
    assert_eq!(
        rust["reference"],
        format!("registry.local/depot-rust@sha256:{}", "a".repeat(64))
    );
    assert!(rust["platform"].is_object(), "{rust}");
}

#[tokio::test]
async fn the_image_list_needs_a_token() {
    let rig = rig().await;
    let reply = rig
        .http
        .get(format!("{}/v1/images", rig.url))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 401);
}

#[tokio::test]
async fn doctor_does_not_warn_when_the_coordinator_approves_images() {
    let rig = rig().await;
    let checks = report(&client_config(&rig)).await;
    let blind = checks.iter().any(|c| {
        c["detail"]
            .as_str()
            .is_some_and(|d| d.contains("no image is approved"))
    });
    assert!(!blind, "{checks:?}");
    let images = check(&checks, "images").expect("an images check");
    assert_eq!(images["verdict"], "ok", "{images}");
    assert!(
        images["detail"].as_str().unwrap().contains("rust"),
        "{images}"
    );
}

#[tokio::test]
async fn doctor_flags_a_profile_whose_image_the_fleet_does_not_approve() {
    let rig = rig().await;
    let mut config = client_config(&rig);
    config
        .profiles
        .insert("mine".into(), profile_using("ghost"));
    config.profiles.insert("fine".into(), profile_using("rust"));
    let checks = report(&config).await;
    let mine = check(&checks, "profile mine").expect("a check for the profile");
    assert_eq!(mine["verdict"], "fail", "{mine}");
    let detail = mine["detail"].as_str().unwrap();
    assert!(
        detail.contains("ghost") && detail.contains("rust"),
        "{detail}"
    );
    let fine = check(&checks, "profile fine");
    assert!(fine.is_none_or(|c| c["verdict"] == "ok"), "{fine:?}");
}

#[tokio::test]
async fn the_client_names_the_alias_before_it_uploads_anything() {
    let rig = rig().await;
    let mut config = client_config(&rig);
    config
        .profiles
        .insert("mine".into(), profile_using("ghost"));
    let tree = rig.dir.path().join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&tree)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    std::fs::write(tree.join("input"), "source\n").unwrap();
    config.client.workspace_roots = vec![tree.clone()];
    let workspace = tree.to_str().unwrap();
    let action = DepotCli::try_parse_from([
        "depot",
        "submit",
        "--workspace",
        workspace,
        "--profile",
        "mine",
        "--",
        "true",
    ])
    .unwrap()
    .action
    .unwrap();
    assert!(matches!(action, Action::Submit(_)));
    let client = HttpClient::connect(&config).unwrap();
    let code = run_with(action, &config, &client, true, rig.dir.path()).await;
    assert_eq!(code, exit::VALIDATION);
    let staged = std::fs::read_dir(rig.dir.path().join("state").join("luggage"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(
        staged, 0,
        "the source was sent for a passenger that could never run"
    );
}
