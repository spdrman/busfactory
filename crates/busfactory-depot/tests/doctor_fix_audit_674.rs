#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::net::SocketAddr;

use busfactory_depot::audit::Entry;
use busfactory_depot::client::HttpClient;
use busfactory_depot::doctor::{fix_node, fix_reload, record_fix};
use busfactory_depot::roster::{NodeChange, Standing};
use busfactory_depot_core::config::Role;
use busfactory_depot_core::config::DepotConfig;
use pool_rig::{pool, token};
use serde_json::json;

fn config_for(pool: &pool_rig::Pool, address: SocketAddr, who: &str) -> DepotConfig {
    let file = pool.dir.path().join(format!("{who}.token"));
    std::fs::write(&file, token(who)).unwrap();
    let mut config = DepotConfig::default();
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
        "busfactory depot config set client.url https://new",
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
        "busfactory depot config set client.url moved",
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

async fn roster_of(config: &DepotConfig) -> Vec<busfactory_depot::roster::Member> {
    HttpClient::connect(config).unwrap().roster().await.unwrap()
}

async fn audit_of(config: &DepotConfig) -> Vec<Entry> {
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
    let (fix, audit) = fix_node(&config, "label-drift", "MARS").await.unwrap();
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
    for id in ["journal-slow", "blob-on-journal", "docker-root-network", "no-load-report", "stop-unconfirmed"] {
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


fn coordinator_file(pool: &pool_rig::Pool, extra: &str) -> std::path::PathBuf {
    let state = pool.coordinator.config().server.state_dir.clone();
    let path = pool.dir.path().join("coordinator.toml");
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\n{extra}")).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_fix_applies_the_coordinator_s_file_through_its_api_and_both_are_audited_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    pool.coordinator.set_config_path(Some(coordinator_file(&pool, "[limits]\nretention_days = 9\n")));
    let client = HttpClient::connect(&config).unwrap();
    let pending = client.pending_reload().await.unwrap();
    assert!(pending.changed.iter().any(|k| k == "limits.retention_days"), "{pending:?}");
    assert_ne!(pool.coordinator.config().limits.retention_days, 9);
    let (fix, audit) = fix_reload(&config).await.unwrap();
    assert!(audit.is_none());
    assert!(fix.contains("busfactory depot reload"), "{fix}");
    assert_eq!(pool.coordinator.config().limits.retention_days, 9);
    let all = audit_of(&config).await;
    let reload = all.iter().rev().find(|e| e.kind == "config_reload").unwrap();
    assert_eq!(reload.actor, "op");
    let entry = all.iter().rev().find(|e| e.kind == "doctor_fix").unwrap();
    assert_eq!((entry.subject.as_str(), entry.actor.as_str()), ("config-unapplied", "op"));
    assert!(entry.detail["changed"].as_array().unwrap().iter().any(|k| k == "limits.retention_days"), "{}", entry.detail);
    assert!(client.pending_reload().await.unwrap().changed.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_an_operator_reloads_the_coordinator_through_its_api_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    pool.coordinator.set_config_path(Some(coordinator_file(&pool, "[limits]\nretention_days = 9\n")));
    let config = config_for(&pool, address, "alice");
    assert!(HttpClient::connect(&config).unwrap().pending_reload().await.is_err());
    assert!(HttpClient::connect(&config).unwrap().reload().await.is_err());
    assert!(fix_reload(&config).await.is_err());
    assert_ne!(pool.coordinator.config().limits.retention_days, 9);
    let operator = config_for(&pool, address, "op");
    assert!(audit_of(&operator).await.iter().all(|e| e.kind != "doctor_fix" && e.kind != "config_reload"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_coordinator_that_knows_no_config_file_refuses_the_reload_and_nothing_is_recorded_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let refused = fix_reload(&config).await.unwrap_err();
    assert!(refused.message.contains("config file"), "{}", refused.message);
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roster_config_diff_fix_adds_a_swarm_node_the_roster_does_not_know_and_is_audited_674() {
    let pool = pool(&[("MARS", pool_rig::size(4, 8))]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let (fix, audit) = fix_node(&config, "roster-config-diff", "mars").await.unwrap();
    assert!(audit.is_none());
    assert!(fix.contains("node add MARS"), "{fix}");
    let member = roster_of(&config).await.into_iter().find(|m| m.hostname == "MARS").unwrap();
    assert_eq!(member.standing, Standing::In);
    let all = audit_of(&config).await;
    let entry = all.iter().rev().find(|e| e.kind == "doctor_fix").unwrap();
    assert_eq!((entry.subject.as_str(), entry.detail["node"].as_str()), ("roster-config-diff", Some("MARS")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roster_config_diff_fix_leaves_a_node_in_maintenance_or_out_alone_674() {
    let pool = pool(&[("MARS", pool_rig::size(4, 8)), ("NAS", pool_rig::size(4, 8))]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let client = HttpClient::connect(&config).unwrap();
    client.set_node("MARS", &NodeChange { standing: Standing::Maintenance, why: "disk swap".into() }).await.unwrap();
    client.set_node("NAS", &NodeChange { standing: Standing::Out, why: "retired".into() }).await.unwrap();
    for node in ["MARS", "NAS"] {
        assert!(fix_node(&config, "roster-config-diff", node).await.is_err(), "{node}");
    }
    let roster = roster_of(&config).await;
    let standing = |name: &str| roster.iter().find(|m| m.hostname == name).unwrap().standing;
    assert_eq!((standing("MARS"), standing("NAS")), (Standing::Maintenance, Standing::Out));
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roster_config_diff_fix_refuses_a_name_that_is_not_a_swarm_node_674() {
    let pool = pool(&[("MARS", pool_rig::size(4, 8))]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    let refused = fix_node(&config, "roster-config-diff", "NAS").await.unwrap_err();
    assert!(refused.message.contains("NAS"), "{}", refused.message);
    assert!(roster_of(&config).await.is_empty());
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roster_config_diff_fix_never_adds_the_coordinator_s_control_node_674() {
    let pool = pool(&[]);
    pool.backend.add_worker_info(busfactory_depot_core::WorkerInfo {
        id: "higara-id".into(),
        hostname: "HIGARA".into(),
        platform: Default::default(),
        eligible: false,
        ineligible_reasons: vec!["pool.manager_takes_jobs is false and the coordinator runs here".into()],
        availability: busfactory_depot_core::Availability::Ready,
        total: pool_rig::size(4, 8),
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        guard: None,
        held_back: None,
        hosts_coordinator: true,
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
    });
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    assert!(fix_node(&config, "roster-config-diff", "HIGARA").await.is_err());
    assert!(roster_of(&config).await.iter().all(|m| m.standing != Standing::In));
    assert!(audit_of(&config).await.iter().all(|e| e.kind != "doctor_fix"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_the_roster_holds_is_not_an_unapplied_change_674() {
    let pool = pool(&[("MARS", pool_rig::size(4, 8))]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    pool.coordinator.set_config_path(Some(coordinator_file(&pool, "")));
    let client = HttpClient::connect(&config).unwrap();
    client.reload().await.unwrap();
    fix_node(&config, "control-eligible", "MARS").await.unwrap();
    let pending = client.pending_reload().await.unwrap();
    assert!(pending.changed.is_empty() && pending.restart_needed.is_empty(), "{pending:?}");
    let reloaded = client.reload().await.unwrap();
    assert!(reloaded.restart_needed.is_empty(), "{reloaded:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_coordinator_file_that_does_not_load_is_reported_as_invalid_config_674() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let config = config_for(&pool, address, "op");
    pool.coordinator.set_config_path(Some(coordinator_file(&pool, "[limits\nretention_days = 9\n")));
    let refused = HttpClient::connect(&config).unwrap().pending_reload().await.unwrap_err();
    assert_eq!(refused.code, busfactory_depot_core::ErrorCode::InvalidConfig, "{}", refused.message);
}
