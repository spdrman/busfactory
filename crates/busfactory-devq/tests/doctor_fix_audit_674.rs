#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::net::SocketAddr;

use busfactory_devq::audit::Entry;
use busfactory_devq::client::HttpClient;
use busfactory_devq::doctor::record_fix;
use busfactory_devq_core::config::DevqConfig;
use pool_rig::{pool, token};
use serde_json::json;

fn config_for(pool: &pool_rig::Pool, address: SocketAddr, who: &str) -> DevqConfig {
    let file = pool.dir.path().join(format!("{who}.token"));
    std::fs::write(&file, token(who)).unwrap();
    let mut config = DevqConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    config
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_doctor_applied_is_in_the_audit_trail_with_who_and_what_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    record_fix(
        &config,
        "discovery",
        "busfactory --devq config set client.url https://new",
        json!({"key": "client.token_file", "value": "/x"}),
    )
    .await
    .unwrap();
    let all: Vec<Entry> = HttpClient::connect(&config).unwrap().audit(0).await.unwrap();
    let last = all.last().unwrap();
    assert_eq!((last.kind.as_str(), last.subject.as_str(), last.actor.as_str()), ("doctor_fix", "discovery", "op"));
    assert_eq!(last.detail["key"], "client.token_file");
    assert!(last.detail["fix"].as_str().unwrap().contains("config set client.url"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discovery_fix_is_recorded_through_the_new_address_not_the_old_one_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let mut config = config_for(&pool, address, "op");
    config.client.url = "http://127.0.0.1:1".into();
    record_fix(
        &config,
        "discovery",
        "busfactory --devq config set client.url moved",
        json!({"key": "client.url", "value": format!("http://{address}")}),
    )
    .await
    .unwrap();
    let live = config_for(&pool, address, "op");
    let all: Vec<Entry> = HttpClient::connect(&live).unwrap().audit(0).await.unwrap();
    assert_eq!(all.last().unwrap().kind, "doctor_fix");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_an_operator_token_records_a_fix_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "alice");
    assert!(record_fix(&config, "discovery", "x", json!({})).await.is_err());
}
