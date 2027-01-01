#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;
#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot_core::api::CacheDrop;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::{ErrorCode, PassengerRequest, PassengerState};
use docker_api::Shared;
use rig::{request, rig_with, Rig, Trip};
use rusqlite::Connection;
use serde_json::{json, Value};

const DAY: u64 = 86_400_000;

#[derive(Default)]
struct Engine {
    hang: AtomicBool,
    volumes: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    failing: AtomicBool,
}

#[async_trait]
impl BusDocker for Engine {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    async fn remove_volume(&self, id: &str) -> Result<(), String> {
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.failing.load(Ordering::SeqCst) {
            return Err("engine unreachable".into());
        }
        self.volumes.lock().unwrap().retain(|v| v != id);
        self.removed.lock().unwrap().push(id.to_string());
        Ok(())
    }

    async fn leftovers(&self, _: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn keep_volumes(&self) -> Result<Vec<Resource>, String> {
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(self
            .volumes
            .lock()
            .unwrap()
            .iter()
            .map(|name| Resource {
                id: name.clone(),
                name: name.clone(),
                bytes: 0,
                volume: true,
                service: None,
            })
            .collect())
    }
}

fn person(name: &str, operator: bool) -> Principal {
    Principal {
        name: name.into(),
        operator,
    }
}

async fn budget_rig(
    extra: impl FnOnce(&mut busfactory_depot_core::config::DepotConfig),
) -> (Rig, Arc<Engine>) {
    let rig = rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
        extra(config);
    })
    .await;
    let engine = Arc::new(Engine::default());
    rig.coordinator.set_janitor(Janitor {
        buses: BTreeMap::from([("w1".to_string(), engine.clone() as Arc<dyn BusDocker>)]),
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    (rig, engine)
}

fn keyed(id: &str, key: &str, extra: Value) -> PassengerRequest {
    let mut body = serde_json::to_value(request(id, &[])).unwrap();
    body["cache_key"] = json!(key);
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn started(rig: &Rig, engine: &Engine, id: &str, key: &str, extra: Value) -> Trip {
    let a = rig.start(keyed(id, key, extra)).await;
    let volume = a
        .spec
        .caches
        .iter()
        .find(|m| m.target == "/work")
        .unwrap()
        .volume
        .clone();
    let mut held = engine.volumes.lock().unwrap();
    if !held.contains(&volume) {
        held.push(volume);
    }
    a
}

async fn ended(rig: &Rig, a: &Trip, bytes: u64) {
    let mut report = serde_json::to_value(a.exited(rig, 0)).unwrap();
    report["keep"] = json!({"start": "cold", "generation": 1, "bytes": bytes});
    let body = serde_json::to_vec(&report).unwrap();
    let status = rig
        .send(
            reqwest::Method::POST,
            format!("{}/report", a.base),
            &a.token,
            body,
        )
        .await;
    assert_eq!(status, 200);
    rig.finish(a, 0).await;
}

async fn held(rig: &Rig, engine: &Engine, id: &str, key: &str, bytes: u64) {
    let a = started(rig, engine, id, key, json!({})).await;
    ended(rig, &a, bytes).await;
}

fn journal(rig: &Rig) -> Connection {
    Connection::open(rig.dir.path().join("state").join("journal.sqlite")).unwrap()
}

fn copies(rig: &Rig) -> Vec<(String, i64)> {
    journal(rig)
        .prepare("SELECT key, bytes FROM cache_key_buses ORDER BY key")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn the_size_the_runner_reports_is_kept_per_copy_and_listed_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    assert_eq!(copies(&rig), [("feature-x".to_string(), 5000)]);
    let status = rig
        .coordinator
        .cache_status(&person("local", true))
        .await
        .unwrap();
    assert_eq!(status.keys.len(), 1);
    let key = &status.keys[0];
    assert_eq!(
        (
            key.key.as_str(),
            key.state.as_str(),
            key.generation,
            key.busy
        ),
        ("feature-x", "clean", 1, false)
    );
    assert_eq!(
        (key.copies[0].bus.as_str(), key.copies[0].bytes),
        ("w1", 5000)
    );
}

#[tokio::test]
async fn a_copy_idle_for_longer_than_idle_days_is_removed_from_its_bus_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    rig.clock.advance(6 * DAY);
    rig.tick().await;
    assert!(engine.removed.lock().unwrap().is_empty());
    assert_eq!(copies(&rig).len(), 1);
    rig.clock.advance(2 * DAY);
    rig.tick().await;
    assert_eq!(engine.removed.lock().unwrap().len(), 1);
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert!(copies(&rig).is_empty());
}

#[tokio::test]
async fn idle_days_is_configurable_697() {
    let (rig, engine) = budget_rig(|config| config.cache.idle_days = 1).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    rig.clock.advance(DAY + 60_000);
    rig.tick().await;
    assert!(copies(&rig).is_empty());
}

#[tokio::test]
async fn a_bus_over_its_byte_budget_drops_the_least_recently_used_idle_copy_first_697() {
    let (rig, engine) = budget_rig(|config| config.cache.max_bytes_per_bus = "10KiB".into()).await;
    held(&rig, &engine, "one", "old", 6000).await;
    rig.clock.advance(60_000);
    held(&rig, &engine, "two", "new", 6000).await;
    rig.clock.advance(120_000);
    rig.tick().await;
    assert_eq!(copies(&rig), [("new".to_string(), 6000)]);
}

#[tokio::test]
async fn a_busy_key_is_never_evicted_even_when_over_budget_697() {
    let (rig, engine) = budget_rig(|config| config.cache.max_bytes_per_bus = "1KiB".into()).await;
    held(&rig, &engine, "one", "busy", 6000).await;
    let running = started(&rig, &engine, "two", "busy", json!({})).await;
    rig.clock.advance(120_000);
    rig.tick().await;
    assert_eq!(copies(&rig).len(), 1);
    assert!(engine.removed.lock().unwrap().is_empty());
    ended(&rig, &running, 6000).await;
}

#[tokio::test]
async fn a_copy_marked_for_removal_goes_whatever_its_age_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    journal(&rig)
        .execute("UPDATE cache_key_buses SET doomed = 1", [])
        .unwrap();
    rig.clock.advance(120_000);
    rig.tick().await;
    assert!(copies(&rig).is_empty());
    assert_eq!(engine.removed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_removal_keeps_the_row_and_is_tried_again_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    journal(&rig)
        .execute("UPDATE cache_key_buses SET doomed = 1", [])
        .unwrap();
    engine.failing.store(true, Ordering::SeqCst);
    rig.clock.advance(120_000);
    rig.tick().await;
    assert_eq!(copies(&rig).len(), 1);
    engine.failing.store(false, Ordering::SeqCst);
    rig.clock.advance(120_000);
    rig.tick().await;
    assert!(copies(&rig).is_empty());
}

#[tokio::test]
async fn the_owner_drops_a_key_and_the_volume_and_rows_go_and_the_audit_says_so_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    let dropped = rig
        .coordinator
        .cache_drop(
            &person("local", false),
            &CacheDrop {
                key: Some("feature-x".into()),
                ..CacheDrop::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (dropped.keys, dropped.volumes, dropped.bytes),
        (vec!["feature-x".to_string()], 1, 5000)
    );
    assert!(copies(&rig).is_empty());
    assert!(engine.volumes.lock().unwrap().is_empty());
    let audit = rig.coordinator.audit_since(0).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.kind == "cache_drop" && e.subject == "feature-x"),
        "{audit:?}"
    );
}

#[tokio::test]
async fn nobody_drops_another_principals_key_but_an_operator_can_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    let drop = CacheDrop {
        key: Some("feature-x".into()),
        ..CacheDrop::default()
    };
    let refused = rig
        .coordinator
        .cache_drop(&person("mallory", false), &drop)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(copies(&rig).len(), 1);
    let status = rig
        .coordinator
        .cache_status(&person("mallory", false))
        .await
        .unwrap();
    assert!(status.keys.is_empty() && status.leftovers.is_empty());
    rig.coordinator
        .cache_drop(&person("root", true), &drop)
        .await
        .unwrap();
    assert!(copies(&rig).is_empty());
}

#[tokio::test]
async fn a_busy_key_cannot_be_dropped_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    let running = started(&rig, &engine, "one", "feature-x", json!({})).await;
    let drop = CacheDrop {
        key: Some("feature-x".into()),
        ..CacheDrop::default()
    };
    let refused = rig
        .coordinator
        .cache_drop(&person("local", false), &drop)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidState);
    assert!(engine.removed.lock().unwrap().is_empty());
    ended(&rig, &running, 10).await;
}

#[tokio::test]
async fn a_key_is_dropped_by_pr_number_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    let key42 = busfactory_depot_core::request::pr_key("acme/widgets", 42);
    let a = started(
        &rig,
        &engine,
        "one",
        &key42,
        json!({"pr": 42, "repo": "acme/widgets"}),
    )
    .await;
    ended(&rig, &a, 100).await;
    held(&rig, &engine, "two", "pr-43", 100).await;
    let by_pr = CacheDrop {
        pr: Some(42),
        repo: Some("acme/widgets".into()),
        ..CacheDrop::default()
    };
    let dropped = rig
        .coordinator
        .cache_drop(&person("local", false), &by_pr)
        .await
        .unwrap();
    assert_eq!(dropped.keys, [key42]);
    assert_eq!(copies(&rig).len(), 1);
    let nothing = CacheDrop {
        pr: Some(99),
        repo: Some("acme/widgets".into()),
        ..CacheDrop::default()
    };
    assert_eq!(
        rig.coordinator
            .cache_drop(&person("local", false), &nothing)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn a_labelled_volume_with_no_row_is_a_leftover_only_operators_see_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    engine
        .volumes
        .lock()
        .unwrap()
        .push("depot-keep-ghost-000000000000".into());
    let status = rig
        .coordinator
        .cache_status(&person("root", true))
        .await
        .unwrap();
    assert_eq!(status.leftovers.len(), 1);
    assert_eq!(
        (
            status.leftovers[0].bus.as_str(),
            status.leftovers[0].volume.as_str()
        ),
        ("w1", "depot-keep-ghost-000000000000")
    );
    let own = rig
        .coordinator
        .cache_status(&person("local", false))
        .await
        .unwrap();
    assert!(own.leftovers.is_empty());
}

#[tokio::test]
async fn a_bus_over_budget_shows_in_the_status_697() {
    let (rig, engine) = budget_rig(|config| config.cache.max_bytes_per_bus = "4KiB".into()).await;
    let a = started(&rig, &engine, "one", "feature-x", json!({})).await;
    ended(&rig, &a, 9000).await;
    let running = started(&rig, &engine, "two", "feature-x", json!({})).await;
    let status = rig
        .coordinator
        .cache_status(&person("root", true))
        .await
        .unwrap();
    assert_eq!(
        (
            status.over_budget[0].bus.as_str(),
            status.over_budget[0].bytes,
            status.over_budget[0].max_bytes
        ),
        ("w1", 9000, 4096)
    );
    ended(&rig, &running, 9000).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_lists_and_drops_over_http_697() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    let client = rig.client();
    let status = client.cache_status().await.unwrap();
    assert_eq!(status.keys[0].key, "feature-x");
    let dropped = client
        .cache_drop(&CacheDrop {
            key: Some("feature-x".into()),
            ..CacheDrop::default()
        })
        .await
        .unwrap();
    assert_eq!(dropped.volumes, 1);
    assert!(client.cache_status().await.unwrap().keys.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cache_status_names_every_bus_the_coordinator_has_an_engine_for_697() {
    let (rig, _engine) = budget_rig(|config| {
        config
            .fleet
            .bus_engines
            .insert("w2".into(), "unix:///run/depot-engines/w2.sock".into());
    })
    .await;
    let status = rig.client().cache_status().await.unwrap();
    assert_eq!(
        status.engine_buses,
        Some(vec!["w1".to_string(), "w2".to_string()])
    );
    let stranger = rig
        .coordinator
        .cache_status(&person("mallory", false))
        .await
        .unwrap();
    assert_eq!(stranger.engine_buses, status.engine_buses);
}

#[tokio::test]
async fn a_volume_on_a_bus_known_only_by_bus_engines_is_removed_through_that_engine_706() {
    let api: Shared = Shared::default();
    let url = docker_api::serve(api.clone()).await;
    let rig = rig_with(|config, _| {
        config.fleet.bus_engines.insert("w1".into(), url.clone());
    })
    .await;
    let a = rig.start(keyed("one", "feature-x", json!({}))).await;
    let volume = a
        .spec
        .caches
        .iter()
        .find(|m| m.target == "/work")
        .unwrap()
        .volume
        .clone();
    ended(&rig, &a, 5000).await;
    let drop = CacheDrop {
        key: Some("feature-x".into()),
        ..CacheDrop::default()
    };
    let dropped = rig
        .coordinator
        .cache_drop(&person("local", false), &drop)
        .await
        .unwrap();
    assert_eq!(dropped.volumes, 1);
    assert_eq!(api.lock().unwrap().removed_volumes, [volume]);
    assert!(copies(&rig).is_empty());
}

#[tokio::test]
async fn a_bus_that_never_answers_does_not_stall_the_dispatch_pass_706() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    journal(&rig)
        .execute("UPDATE cache_key_buses SET doomed = 1", [])
        .unwrap();
    engine.hang.store(true, Ordering::SeqCst);
    rig.clock.advance(120_000);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        rig.coordinator.reconcile(),
    )
    .await
    .expect("the pass finished while the bus hangs")
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn every_bus_call_of_the_upkeep_has_a_timeout_706() {
    let (rig, engine) = budget_rig(|_| {}).await;
    let db = journal(&rig);
    db.execute(
        "INSERT INTO cache_keys (principal, platform, key, created_ms, last_used_ms) VALUES ('local', 'amd64', 'k', 0, 0)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO cache_key_buses (principal, platform, key, bus, volume, bytes, updated_ms, doomed) VALUES ('local', 'amd64', 'k', 'w1', 'depot-keep-x', 1, 0, 1)",
        [],
    )
    .unwrap();
    engine.hang.store(true, Ordering::SeqCst);
    rig.clock.advance(120_000);
    tokio::time::timeout(
        std::time::Duration::from_secs(600),
        rig.coordinator.cache_upkeep(),
    )
    .await
    .expect("the upkeep gives up on a bus that does not answer")
    .unwrap();
    assert_eq!(copies(&rig).len(), 1);
}

fn key_rows(rig: &Rig) -> Vec<String> {
    journal(rig)
        .prepare("SELECT key FROM cache_keys ORDER BY key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn expired_in_audit(rig: &Rig) -> Vec<String> {
    rig.coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "cache_key_expired")
        .map(|e| e.subject)
        .collect()
}

#[tokio::test]
async fn a_key_row_goes_with_its_last_idle_copy_and_the_audit_says_so_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    rig.clock.advance(8 * DAY);
    rig.tick().await;
    assert!(copies(&rig).is_empty());
    assert!(key_rows(&rig).is_empty(), "{:?}", key_rows(&rig));
    assert_eq!(expired_in_audit(&rig), ["feature-x"]);
}

#[tokio::test]
async fn a_key_row_with_no_copies_stays_until_it_has_been_idle_for_idle_days_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    journal(&rig)
        .execute("DELETE FROM cache_key_buses", [])
        .unwrap();
    rig.clock.advance(6 * DAY);
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["feature-x"]);
    rig.clock.advance(2 * DAY);
    rig.tick().await;
    assert!(key_rows(&rig).is_empty(), "{:?}", key_rows(&rig));
}

#[tokio::test]
async fn a_key_row_with_no_copies_expires_on_a_fleet_with_no_bus_engines_945() {
    let rig = rig_with(|_, _| {}).await;
    journal(&rig)
        .execute(
            "INSERT INTO cache_keys (principal, platform, key, created_ms, last_used_ms)
             VALUES ('local', 'amd64', 'feature-x', 0, 0)",
            [],
        )
        .unwrap();
    rig.clock.advance(8 * DAY);
    rig.tick().await;
    assert!(key_rows(&rig).is_empty(), "{:?}", key_rows(&rig));
    assert_eq!(expired_in_audit(&rig), ["feature-x"]);
}

#[tokio::test]
async fn a_key_whose_copy_could_not_be_removed_keeps_its_row_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    engine.failing.store(true, Ordering::SeqCst);
    rig.clock.advance(8 * DAY);
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["feature-x"]);
    assert_eq!(copies(&rig).len(), 1);
    assert!(expired_in_audit(&rig).is_empty());
}

#[tokio::test]
async fn a_key_used_again_before_the_sweep_is_not_expired_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "feature-x", 5000).await;
    rig.clock.advance(6 * DAY);
    held(&rig, &engine, "two", "feature-x", 5000).await;
    rig.clock.advance(6 * DAY);
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["feature-x"]);
    assert!(expired_in_audit(&rig).is_empty());
}

#[tokio::test]
async fn a_passenger_whose_key_row_was_forgotten_under_it_still_launches_945() {
    let (rig, _engine) = budget_rig(|_| {}).await;
    let passenger = rig
        .coordinator
        .submit(
            &person("local", true),
            &keyed("one", "feature-x", json!({})),
        )
        .unwrap()
        .ticket_id;
    journal(&rig)
        .execute("DELETE FROM cache_keys WHERE key = 'feature-x'", [])
        .unwrap();
    let first = rig.coordinator.reconcile().await;
    let second = rig.coordinator.reconcile().await;
    let third = rig.coordinator.reconcile().await;
    assert!(
        first.is_ok() && second.is_ok() && third.is_ok(),
        "first={first:?} second={second:?} third={third:?}"
    );
    assert_ne!(rig.state(passenger), PassengerState::Submitted);
}

fn older(seconds: u64, extra: Value) -> CacheDrop {
    let mut body = json!({ "older_than_seconds": seconds });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn limited(keys: u32) -> impl FnOnce(&mut busfactory_depot_core::config::DepotConfig) {
    move |config| {
        let mut cache = serde_json::to_value(&config.cache).unwrap();
        cache["max_keys_per_principal"] = json!(keys);
        config.cache = serde_json::from_value(cache).unwrap();
    }
}

fn plant(rig: &Rig, principal: &str, platform: &str, key: &str) {
    journal(rig)
        .execute(
            "INSERT INTO cache_keys (principal, platform, key, created_ms, last_used_ms)
             VALUES (?1, ?2, ?3, 0, 0)",
            [principal, platform, key],
        )
        .unwrap();
}

async fn two_ages(rig: &Rig, engine: &Engine) {
    held(rig, engine, "one", "old-key", 5000).await;
    rig.clock.advance(3 * 3_600_000);
    held(rig, engine, "two", "new-key", 3000).await;
}

#[tokio::test]
async fn drop_older_than_removes_only_the_keys_unused_for_that_long_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    two_ages(&rig, &engine).await;
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &older(7200, json!({})))
        .await
        .unwrap();
    assert_eq!(done.keys, ["old-key"]);
    assert_eq!((done.volumes, done.bytes), (1, 5000));
    assert_eq!(key_rows(&rig), ["new-key"]);
    assert_eq!(copies(&rig), [("new-key".to_string(), 3000)]);
    assert_eq!(engine.removed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn drop_older_than_with_nothing_that_old_answers_empty_and_removes_nothing_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    two_ages(&rig, &engine).await;
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &older(3 * 86_400, json!({})))
        .await
        .unwrap();
    assert!(done.keys.is_empty(), "{:?}", done.keys);
    assert_eq!(key_rows(&rig), ["new-key", "old-key"]);
}

#[tokio::test]
async fn drop_older_than_skips_a_key_a_passenger_holds_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "idle-key", 5000).await;
    let _busy = started(&rig, &engine, "two", "busy-key", json!({})).await;
    rig.clock.advance(3 * 3_600_000);
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &older(7200, json!({})))
        .await
        .unwrap();
    assert_eq!(done.keys, ["idle-key"]);
    assert_eq!(key_rows(&rig), ["busy-key"]);
}

#[tokio::test]
async fn drop_older_than_can_be_narrowed_to_a_principal_and_a_platform_945() {
    let (rig, _engine) = budget_rig(|_| {}).await;
    plant(&rig, "alice", "amd64", "k1");
    plant(&rig, "alice", "arm64", "k2");
    plant(&rig, "bob", "amd64", "k3");
    rig.clock.advance(DAY);
    let done = rig
        .coordinator
        .cache_drop(
            &person("root", true),
            &older(3600, json!({ "principal": "alice", "platform": "arm64" })),
        )
        .await
        .unwrap();
    assert_eq!(done.keys, ["k2"]);
    assert_eq!(key_rows(&rig), ["k1", "k3"]);
    let rest = rig
        .coordinator
        .cache_drop(
            &person("root", true),
            &older(3600, json!({ "principal": "alice" })),
        )
        .await
        .unwrap();
    assert_eq!(rest.keys, ["k1"]);
    assert_eq!(key_rows(&rig), ["k3"]);
}

#[tokio::test]
async fn a_person_who_is_not_an_operator_cannot_reach_another_principals_keys_945() {
    let (rig, _engine) = budget_rig(|_| {}).await;
    plant(&rig, "alice", "amd64", "k1");
    rig.clock.advance(DAY);
    let done = rig
        .coordinator
        .cache_drop(
            &person("local", false),
            &older(3600, json!({ "principal": "alice" })),
        )
        .await
        .unwrap();
    assert!(done.keys.is_empty(), "{:?}", done.keys);
    assert_eq!(key_rows(&rig), ["k1"]);
}

#[tokio::test]
async fn a_principal_over_max_keys_loses_its_least_recently_used_keys_945() {
    let (rig, engine) = budget_rig(limited(2)).await;
    for (id, key) in [("a", "k1"), ("b", "k2"), ("c", "k3"), ("d", "k4")] {
        rig.clock.advance(3_600_000);
        held(&rig, &engine, id, key, 1000).await;
    }
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["k3", "k4"]);
    assert_eq!(
        copies(&rig),
        [("k3".to_string(), 1000), ("k4".to_string(), 1000)]
    );
    assert_eq!(engine.removed.lock().unwrap().len(), 2);
    let limited_keys: Vec<String> = rig
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "cache_key_limited")
        .map(|e| e.subject)
        .collect();
    assert_eq!(limited_keys, ["k1", "k2"]);
}

#[tokio::test]
async fn the_key_limit_counts_a_busy_key_but_never_drops_it_945() {
    let (rig, engine) = budget_rig(limited(2)).await;
    plant(&rig, "local", "amd64", "busy-old");
    for (id, key) in [("b", "k2"), ("c", "k3")] {
        rig.clock.advance(3_600_000);
        held(&rig, &engine, id, key, 1000).await;
    }
    rig.coordinator
        .submit(&person("local", true), &keyed("a", "busy-old", json!({})))
        .unwrap();
    rig.clock.advance(120_000);
    rig.coordinator.cache_upkeep().await.unwrap();
    assert_eq!(key_rows(&rig), ["busy-old", "k3"]);
}

#[tokio::test]
async fn with_no_limit_set_no_key_is_dropped_for_being_many_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    for (id, key) in [("a", "k1"), ("b", "k2"), ("c", "k3")] {
        rig.clock.advance(3_600_000);
        held(&rig, &engine, id, key, 1000).await;
    }
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["k1", "k2", "k3"]);
}

#[tokio::test]
async fn a_limit_of_keys_is_counted_per_principal_945() {
    let (rig, engine) = budget_rig(limited(1)).await;
    plant(&rig, "alice", "amd64", "a1");
    plant(&rig, "bob", "amd64", "b1");
    held(&rig, &engine, "a", "mine", 1000).await;
    rig.tick().await;
    assert_eq!(key_rows(&rig), ["a1", "b1", "mine"]);
}

async fn plan(rig: &Rig, body: Value) -> (reqwest::StatusCode, Value) {
    let token = std::fs::read_to_string(
        rig.coordinator
            .config()
            .server
            .state_dir
            .join("client.token"),
    )
    .unwrap();
    let reply = rig
        .http
        .post(format!("{}/v1/cache/drop-plan", rig.url))
        .bearer_auth(token.trim())
        .header("depot-protocol", "3")
        .body(serde_json::to_vec(&body).unwrap())
        .send()
        .await
        .unwrap();
    let status = reply.status();
    let body = serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap_or(Value::Null);
    (status, body)
}

fn no_cache_drop_in_audit(rig: &Rig) -> bool {
    rig.coordinator
        .audit_since(0)
        .unwrap()
        .iter()
        .all(|e| e.kind != "cache_drop")
}

#[tokio::test]
async fn the_plan_of_an_age_drop_names_what_would_go_and_removes_nothing_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    two_ages(&rig, &engine).await;
    let (status, body) = plan(&rig, json!({ "older_than_seconds": 7200 })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["keys"], json!(["old-key"]));
    assert_eq!(
        (body["volumes"].as_u64(), body["bytes"].as_u64()),
        (Some(1), Some(5000))
    );
    assert_eq!(key_rows(&rig), ["new-key", "old-key"]);
    assert_eq!(copies(&rig).len(), 2);
    assert!(engine.removed.lock().unwrap().is_empty());
    assert!(no_cache_drop_in_audit(&rig));
}

#[tokio::test]
async fn the_plan_of_one_named_key_removes_nothing_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    two_ages(&rig, &engine).await;
    let (status, body) = plan(&rig, json!({ "key": "old-key" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["keys"], json!(["old-key"]));
    assert_eq!(body["volumes"], 1);
    assert_eq!(key_rows(&rig), ["new-key", "old-key"]);
    assert!(engine.removed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_plan_of_a_named_key_a_passenger_holds_is_refused_like_the_drop_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    let _busy = started(&rig, &engine, "one", "busy-key", json!({})).await;
    let (status, body) = plan(&rig, json!({ "key": "busy-key" })).await;
    assert_eq!(status, 409, "{body}");
    let real = rig
        .coordinator
        .cache_drop(
            &person("local", false),
            &serde_json::from_value(json!({ "key": "busy-key" })).unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(real.code, ErrorCode::InvalidState);
}

#[tokio::test]
async fn the_plan_of_a_merged_drop_counts_the_passengers_it_would_cancel_and_cancels_none_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    let busy = started(&rig, &engine, "one", "busy-key", json!({})).await;
    let before = rig.state(busy.passenger);
    let (status, body) = plan(&rig, json!({ "key": "busy-key", "reason": "merged" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["passengers_cancelled"], 1);
    assert_eq!(rig.state(busy.passenger), before);
    assert_eq!(key_rows(&rig), ["busy-key"]);
}

#[tokio::test]
async fn an_age_drop_goes_on_past_a_key_whose_copy_cannot_be_removed_and_names_it_945() {
    let (rig, engine) = budget_rig(|_| {}).await;
    held(&rig, &engine, "one", "a-held", 5000).await;
    plant(&rig, "local", "amd64", "z-bare");
    engine.failing.store(true, Ordering::SeqCst);
    rig.clock.advance(DAY);
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &older(3600, json!({})))
        .await
        .unwrap();
    assert_eq!(done.keys, ["z-bare"]);
    let sent = serde_json::to_value(&done).unwrap();
    let skipped = sent["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{sent}");
    assert!(skipped[0].as_str().unwrap().contains("a-held"), "{sent}");
    assert_eq!(key_rows(&rig), ["a-held"]);
}
