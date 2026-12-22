#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_devq::client::coordinator_url;
use busfactory_devq::doctor::examine;
use busfactory_devq_core::config::DevqConfig;
use rig::{rig_with, Rig};

fn client_config(rig: &Rig) -> DevqConfig {
    let mut config = DevqConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    config
}

async fn checks(config: &DevqConfig) -> Vec<serde_json::Value> {
    let report = serde_json::to_value(examine(config).await).unwrap();
    report["checks"].as_array().unwrap().clone()
}

async fn pointer(rig: &Rig) -> (u16, String) {
    let reply = rig
        .http
        .get(format!("{}/.well-known/devq", rig.url))
        .send()
        .await
        .unwrap();
    (reply.status().as_u16(), reply.text().await.unwrap())
}

#[tokio::test]
async fn the_coordinator_says_where_it_lives_without_a_token() {
    let rig = rig_with(|config, _| {
        config.pool.name = "lab".into();
        config.server.public_url = Some("https://nas.example:8787".into());
    })
    .await;
    let (status, body) = pointer(&rig).await;
    assert_eq!(status, 200, "{body}");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["pool"], "lab");
    assert_eq!(body["url"], "https://nas.example:8787");
}

#[tokio::test]
async fn the_pointer_never_carries_a_token() {
    let rig = rig_with(|_, _| {}).await;
    let token = std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string();
    let (status, body) = pointer(&rig).await;
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains(&token), "{body}");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(body["url"].is_null(), "{body}");
}

#[test]
fn a_published_address_has_to_be_https_unless_it_is_loopback() {
    for (url, fine) in [
        ("https://nas.example:8787", true),
        ("http://127.0.0.1:8787", true),
        ("http://nas.example:8787", false),
        ("not a url", false),
    ] {
        let text = format!("[server]\npublic_url = {url:?}\n");
        assert_eq!(DevqConfig::parse(&text).is_ok(), fine, "{url}");
    }
}

#[test]
fn the_environment_wins_over_the_config_and_says_so() {
    let mut config = DevqConfig::default();
    config.client.url = "https://from-config:8787".into();
    assert_eq!(
        coordinator_url(&config, Some("https://from-env:8787")),
        ("https://from-env:8787".to_string(), "DEVQ_COORDINATOR_URL")
    );
    assert_eq!(
        coordinator_url(&config, Some("")),
        ("https://from-config:8787".to_string(), "config")
    );
    assert_eq!(
        coordinator_url(&config, None),
        ("https://from-config:8787".to_string(), "config")
    );
}

#[tokio::test]
async fn doctor_says_how_it_found_the_coordinator() {
    let rig = rig_with(|_, _| {}).await;
    let checks = checks(&client_config(&rig)).await;
    let found = checks.iter().find(|c| c["check"] == "coordinator").unwrap();
    assert!(
        found["detail"].as_str().unwrap().contains("(config)"),
        "{found}"
    );
}

#[tokio::test]
async fn doctor_follows_a_pointer_to_a_moved_coordinator_in_words_and_not_in_deeds() {
    let rig = rig_with(|config, _| {
        config.server.public_url = Some("https://moved.example:8787".into());
    })
    .await;
    let checks = checks(&client_config(&rig)).await;
    let found = checks
        .iter()
        .find(|c| c["check"] == "discovery")
        .expect("a discovery check");
    assert_eq!(found["verdict"], "warn", "{found}");
    let detail = found["detail"].as_str().unwrap();
    assert!(detail.contains("https://moved.example:8787"), "{detail}");
    assert!(detail.contains("client.url"), "{detail}");
}

#[tokio::test]
async fn doctor_is_quiet_when_the_pointer_matches() {
    let rig = rig_with(|_, _| {}).await;
    let mut config = client_config(&rig);
    config.client.url = rig.url.clone();
    let checks = checks(&config).await;
    assert!(
        checks.iter().all(|c| c["check"] != "discovery"),
        "{checks:?}"
    );
}
