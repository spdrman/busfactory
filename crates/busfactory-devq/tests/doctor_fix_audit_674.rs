#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::net::SocketAddr;

use busfactory_devq::audit::Entry;
use busfactory_devq::client::HttpClient;
use busfactory_devq::doctor::{fix_node, record_fix};
use busfactory_devq::roster::{NodeChange, Standing};
use busfactory_devq_core::config::Role;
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

async fn roster_of(config: &DevqConfig) -> Vec<busfactory_devq::roster::Member> {
    HttpClient::connect(config).unwrap().roster().await.unwrap()
}

async fn audit_of(config: &DevqConfig) -> Vec<Entry> {
    HttpClient::connect(config).unwrap().audit(0).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_eligible_fix_sets_the_role_and_is_audited_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    fix_node(&config, "control-eligible", "MARS").await.unwrap();
    let member = roster_of(&config).await.into_iter().find(|m| m.hostname == "MARS").unwrap();
    assert_eq!(member.role, Some(Role::Control));
    let all = audit_of(&config).await;
    let fix = all.iter().rev().find(|e| e.kind == "doctor_fix").unwrap();
    assert_eq!((fix.subject.as_str(), fix.actor.as_str()), ("control-eligible", "op"));
    assert_eq!(fix.detail["node"], "MARS");
    assert!(fix.detail["fix"].as_str().unwrap().contains("node role MARS control"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn label_drift_fix_is_refused_for_a_node_the_roster_has_out_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let out = NodeChange { standing: Standing::Out, why: "maintenance".into() };
    HttpClient::connect(&config).unwrap().set_node("MARS", &out).await.unwrap();
    assert!(fix_node(&config, "label-drift", "MARS").await.is_err());
    let member = roster_of(&config).await.into_iter().find(|m| m.hostname == "MARS").unwrap();
    assert_eq!(member.standing, Standing::Out);
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
    assert!(fix_node(&config, "label-drift", "UNKNOWN").await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn label_drift_fix_runs_for_a_node_the_roster_has_in_and_is_audited_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let member = NodeChange { standing: Standing::In, why: "joined".into() };
    HttpClient::connect(&config).unwrap().set_node("MARS", &member).await.unwrap();
    let (fix, audit) = fix_node(&config, "label-drift", "mars").await.unwrap();
    assert!(audit.is_none());
    assert!(fix.contains("node add MARS"), "{fix}");
    let all = audit_of(&config).await;
    let entry = all.iter().rev().find(|e| e.kind == "doctor_fix").unwrap();
    assert_eq!((entry.subject.as_str(), entry.detail["node"].as_str()), ("label-drift", Some("MARS")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_that_moves_data_or_needs_root_changes_nothing_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    for id in ["journal-slow", "blob-on-journal", "docker-root-network", "no-load-report", "stop-unconfirmed", "roster-config-diff"] {
        assert!(fix_node(&config, id, "MARS").await.is_err(), "{id}");
    }
    assert!(roster_of(&config).await.is_empty());
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_roster_change_leaves_no_doctor_fix_entry_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "alice");
    assert!(fix_node(&config, "control-eligible", "MARS").await.is_err());
    let operator = config_for(&pool, address, "op");
    assert!(audit_of(&operator).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn label_drift_fix_calls_swarm_with_its_hostname_when_the_roster_key_differs_in_case_674() {
    let pool = pool(&[("MARS", pool_rig::size(4, 8))]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let member = NodeChange { standing: Standing::In, why: "joined".into() };
    let _ = HttpClient::connect(&config).unwrap().set_node("mars", &member).await;
    let (fix, audit) = fix_node(&config, "label-drift", "MARS").await.unwrap();
    assert!(audit.is_none());
    assert!(fix.contains("node add MARS"), "{fix}");
    let all = audit_of(&config).await;
    let entry = all.iter().rev().find(|e| e.kind == "doctor_fix").unwrap();
    assert_eq!(entry.detail["node"], "MARS");
}
