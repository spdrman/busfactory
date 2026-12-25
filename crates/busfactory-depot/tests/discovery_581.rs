#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::client::coordinator_url;
use busfactory_depot::doctor::examine;
use busfactory_depot_core::config::DepotConfig;
use rig::{rig_with, Rig};

fn client_config(rig: &Rig) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    config
}

async fn checks(config: &DepotConfig) -> Vec<serde_json::Value> {
    let report = serde_json::to_value(examine(config).await).unwrap();
    report["checks"].as_array().unwrap().clone()
}

async fn pointer(rig: &Rig) -> (u16, String) {
    let reply = rig
        .http
        .get(format!("{}/.well-known/depot", rig.url))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    (reply.status().as_u16(), reply.text().await.unwrap())
}

#[tokio::test]
async fn the_coordinator_says_where_it_lives_without_a_token() {
    let rig = rig_with(|config, _| {
        config.fleet.name = "lab".into();
        config.server.public_url = Some("https://nas.example:8787".into());
    })
    .await;
    let (status, body) = pointer(&rig).await;
    assert_eq!(status, 200, "{body}");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["fleet"], "lab");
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
        assert_eq!(DepotConfig::parse(&text).is_ok(), fine, "{url}");
    }
}

#[test]
fn the_environment_wins_over_the_config_and_says_so() {
    let mut config = DepotConfig::default();
    config.client.url = "https://from-config:8787".into();
    assert_eq!(
        coordinator_url(&config, Some("https://from-env:8787")),
        ("https://from-env:8787".to_string(), "DEPOT_COORDINATOR_URL")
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

use busfactory_depot::cli;
use busfactory_depot::client::HttpClient;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::ErrorCode;

fn port_of(rig: &Rig) -> u16 {
    rig.url.rsplit(':').next().unwrap().parse().unwrap()
}

fn token_of(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join("state").join("client.token")
}

#[tokio::test]
async fn a_client_never_follows_a_plain_http_address_even_with_a_ca() {
    let pems = tempfile::tempdir().unwrap();
    let (cert, _) = certified(pems.path(), "ca");
    let new = rig_with(|_, _| {}).await;
    let old = rig_with(|config, _| config.server.public_url = Some(new.url.clone())).await;
    let mut config = client_config(&old);
    config.client.token_file = Some(token_of(&new));
    config.client.ca_file = Some(cert);
    let client = HttpClient::connect_following(&config).await.unwrap();
    assert_eq!(
        client.buses().await.unwrap_err().code,
        ErrorCode::Unauthenticated
    );
}

#[tokio::test]
async fn a_client_without_a_ca_file_never_follows() {
    let pems = tempfile::tempdir().unwrap();
    let (cert, key) = certified(pems.path(), "moved");
    let new = rig_with(|config, _| {
        config.server.tls_cert = Some(cert.clone());
        config.server.tls_key = Some(key.clone());
    })
    .await;
    let moved = format!("https://localhost:{}", port_of(&new));
    let old = rig_with(|config, _| config.server.public_url = Some(moved.clone())).await;
    let mut config = client_config(&old);
    config.client.token_file = Some(token_of(&new));
    let client = HttpClient::connect_following(&config).await.unwrap();
    assert_eq!(
        client.buses().await.unwrap_err().code,
        ErrorCode::Unauthenticated
    );
}

#[tokio::test]
async fn a_client_stays_put_when_the_published_address_does_not_answer() {
    let old = rig_with(|config, _| {
        config.server.public_url = Some("https://127.0.0.1:1".into());
    })
    .await;
    let client = HttpClient::connect_following(&client_config(&old))
        .await
        .unwrap();
    assert_eq!(client.buses().await.unwrap().buses.len(), 1);
}

fn certified(dir: &std::path::Path, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let pair = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let (cert, key) = (
        dir.join(format!("{name}.pem")),
        dir.join(format!("{name}.key")),
    );
    std::fs::write(&cert, pair.cert.pem()).unwrap();
    std::fs::write(&key, pair.key_pair.serialize_pem()).unwrap();
    (cert, key)
}

#[tokio::test]
async fn a_client_follows_over_tls_only_to_a_certificate_from_its_own_ca() {
    let pems = tempfile::tempdir().unwrap();
    let (cert, key) = certified(pems.path(), "moved");
    let (other, _) = certified(pems.path(), "other");
    let new = rig_with(|config, _| {
        config.server.tls_cert = Some(cert.clone());
        config.server.tls_key = Some(key.clone());
    })
    .await;
    let moved = format!("https://localhost:{}", port_of(&new));
    let old = rig_with(|config, _| config.server.public_url = Some(moved.clone())).await;

    let mut trusting = client_config(&old);
    trusting.client.token_file = Some(token_of(&new));
    trusting.client.ca_file = Some(cert.clone());
    let followed = HttpClient::connect_following(&trusting).await.unwrap();
    assert_eq!(followed.buses().await.unwrap().buses.len(), 1);

    let mut strangers = client_config(&old);
    strangers.client.ca_file = Some(other);
    let stayed = HttpClient::connect_following(&strangers).await.unwrap();
    assert_eq!(stayed.buses().await.unwrap().buses.len(), 1);
}

fn config_set(path: &std::path::Path, key: &str, value: &str) -> u8 {
    cli::run(cli::parse(
        [
            "config",
            "set",
            key,
            value,
            "--config",
            path.to_str().unwrap(),
        ]
        .map(Into::into),
    ))
}

#[test]
fn config_set_writes_the_client_url_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[client]\ntoken_file = \"/tokens/me\"\n").unwrap();
    assert_eq!(
        config_set(&path, "client.url", "https://nas.example:8787"),
        0
    );
    let config = DepotConfig::load(Some(&path)).unwrap();
    assert_eq!(config.client.url, "https://nas.example:8787");
    assert_eq!(
        config.client.token_file.unwrap().to_str(),
        Some("/tokens/me")
    );
}

#[test]
fn config_set_makes_the_file_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("depot").join("config.toml");
    assert_eq!(
        config_set(&path, "client.url", "https://nas.example:8787"),
        0
    );
    assert_eq!(
        DepotConfig::load(Some(&path)).unwrap().client.url,
        "https://nas.example:8787"
    );
}

#[test]
fn config_set_refuses_what_it_does_not_manage_and_leaves_the_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let before = "[fleet]\nname = \"lab\"\n";
    std::fs::write(&path, before).unwrap();
    assert_ne!(config_set(&path, "fleet.name", "other"), 0);
    assert_ne!(config_set(&path, "client.nope", "x"), 0);
    assert_ne!(
        config_set(&path, "client.url", "http://nas.example:8787"),
        0
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}
