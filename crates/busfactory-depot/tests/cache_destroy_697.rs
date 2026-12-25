#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot_core::api::CacheDrop;
use busfactory_depot_core::config::{DepotConfig, Forge};
use busfactory_depot_core::{ErrorCode, PassengerRequest, PassengerState};
use rig::{request, rig_with, Rig, Trip};
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Engine {
    volumes: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    failing: AtomicBool,
    unlistable: AtomicBool,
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
        if self.unlistable.load(Ordering::SeqCst) {
            return Err("engine unreachable".into());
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

#[derive(Default)]
struct ForgeLog {
    answers: Mutex<HashMap<String, (u16, String)>>,
    asked: Mutex<Vec<(String, String)>>,
}

async fn forge_serve(answers: HashMap<String, (u16, String)>) -> (SocketAddr, Arc<ForgeLog>) {
    let state = Arc::new(ForgeLog {
        answers: Mutex::new(answers),
        asked: Mutex::default(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = state.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..n]).to_string();
                let path = text
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let bearer = text
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("authorization: ")
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                seen.asked.lock().unwrap().push((path.clone(), bearer));
                let (status, body) = seen
                    .answers
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or((404, "{}".into()));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    (address, state)
}

fn person(name: &str, operator: bool) -> Principal {
    Principal {
        name: name.into(),
        operator,
    }
}

async fn destroy_rig(extra: impl FnOnce(&mut DepotConfig)) -> (Rig, Arc<Engine>) {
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

fn key42() -> String {
    busfactory_depot_core::request::pr_key("acme/widgets", 42)
}

fn pr42() -> Value {
    json!({"pr": 42, "repo": "acme/widgets"})
}

async fn started(rig: &Rig, engine: &Engine, id: &str, extra: Value) -> Trip {
    let a = rig.start(keyed(id, &key42(), extra)).await;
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

async fn held(rig: &Rig, engine: &Engine, id: &str) {
    let a = started(rig, engine, id, pr42()).await;
    let mut report = serde_json::to_value(a.exited(rig, 0)).unwrap();
    report["keep"] = json!({"start": "cold", "generation": 1, "bytes": 5000});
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
    rig.finish(&a, 0).await;
}

fn journal(rig: &Rig) -> Connection {
    Connection::open(rig.dir.path().join("state").join("journal.sqlite")).unwrap()
}

fn rows(rig: &Rig) -> (i64, i64) {
    counts(rig.dir.path())
}

fn counts(dir: &std::path::Path) -> (i64, i64) {
    let db = Connection::open(dir.join("state").join("journal.sqlite")).unwrap();
    let count = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    (count("cache_keys"), count("cache_key_buses"))
}

fn merged(pr: u64) -> CacheDrop {
    CacheDrop {
        pr: Some(pr),
        repo: Some("acme/widgets".into()),
        reason: Some("merged".into()),
        ..CacheDrop::default()
    }
}

fn audit_of(rig: &Rig, kind: &str) -> Vec<Value> {
    rig.coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kind)
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}

#[tokio::test]
async fn a_merged_pr_destroys_its_key_volumes_rows_and_audits_both_ends_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert!(done.destroying.is_empty(), "{:?}", done.destroying);
    assert_eq!(
        (done.keys, done.volumes, done.bytes),
        (vec![key42()], 1, 5000)
    );
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
    let started = audit_of(&rig, "cache_destroy_started");
    let finished = audit_of(&rig, "cache_destroyed");
    assert_eq!(
        (started.len(), finished.len()),
        (1, 1),
        "{started:?} {finished:?}"
    );
    let detail = &started[0]["detail"];
    assert_eq!(
        (detail["pr"].as_u64(), detail["reason"].as_str()),
        (Some(42), Some("merged"))
    );
    assert_eq!(detail["bytes"], 5000, "{detail}");
    assert!(
        detail["volumes"].as_array().is_some_and(|v| v.len() == 1),
        "{detail}"
    );
    assert_eq!(finished[0]["subject"], key42());
}

#[tokio::test]
async fn a_merged_drop_names_the_keys_still_destroying_while_a_bus_does_not_answer_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    engine.failing.store(true, Ordering::SeqCst);
    let stalled = rig
        .coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert_eq!(stalled.destroying, vec![key42()]);
    assert_eq!(rows(&rig), (1, 1));
    engine.failing.store(false, Ordering::SeqCst);
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
}

#[tokio::test]
async fn queued_and_running_passengers_of_the_key_are_cancelled_first_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let running = started(&rig, &engine, "two", pr42()).await;
    let queued = rig
        .coordinator
        .submit(&rig::operator(), &keyed("three", &key42(), pr42()))
        .unwrap()
        .ticket_id;
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert_eq!(done.passengers_cancelled, 2);
    for _ in 0..4 {
        rig.tick().await;
    }
    assert_eq!(rig.state(running.passenger), PassengerState::Cancelled);
    assert_eq!(rig.state(queued), PassengerState::Cancelled);
    let reason = rig.status(queued).reason.unwrap_or_default();
    assert!(
        reason.contains("cache key destroyed: PR #42 merged"),
        "{reason}"
    );
    assert_eq!(rows(&rig), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bus_that_does_not_answer_keeps_the_key_destroying_until_it_does_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    engine.failing.store(true, Ordering::SeqCst);
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(rows(&rig), (1, 1));
    let status = rig
        .coordinator
        .cache_status(&person("local", false))
        .await
        .unwrap();
    assert_eq!(status.keys[0].state, "destroying");
    assert!(status.keys[0].destroy_started_ms.is_some());
    assert!(audit_of(&rig, "cache_destroyed").is_empty());
    let refused = rig
        .coordinator
        .submit(&rig::operator(), &keyed("again", &key42(), pr42()))
        .unwrap_err();
    assert!(
        refused.message.contains("destroyed") && refused.message.contains("retry"),
        "{}",
        refused.message
    );
    engine.failing.store(false, Ordering::SeqCst);
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
    assert_eq!(audit_of(&rig, "cache_destroyed").len(), 1);
}

#[tokio::test]
async fn a_merged_pr_cannot_be_submitted_again_but_a_closed_one_starts_over_at_generation_one_697()
{
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    rig.tick().await;
    let refused = rig
        .coordinator
        .submit(&rig::operator(), &keyed("two", &key42(), pr42()))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidState);
    assert!(refused.message.contains("merged"), "{}", refused.message);

    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    journal(&rig)
        .execute("UPDATE cache_keys SET generation = 4", [])
        .unwrap();
    let closed = CacheDrop {
        reason: Some("closed".into()),
        ..merged(42)
    };
    rig.coordinator
        .cache_drop(&person("local", false), &closed)
        .await
        .unwrap();
    rig.tick().await;
    rig.coordinator
        .submit(&rig::operator(), &keyed("two", &key42(), pr42()))
        .unwrap();
    let generation: i64 = journal(&rig)
        .query_row("SELECT generation FROM cache_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(generation, 1);
}

#[tokio::test]
async fn a_plain_drop_still_refuses_a_busy_key_while_a_merge_destroy_does_not_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    let running = started(&rig, &engine, "one", pr42()).await;
    let plain = CacheDrop {
        pr: Some(42),
        repo: Some("acme/widgets".into()),
        ..CacheDrop::default()
    };
    let refused = rig
        .coordinator
        .cache_drop(&person("local", false), &plain)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidState);
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    for _ in 0..4 {
        rig.tick().await;
    }
    assert_eq!(rig.state(running.passenger), PassengerState::Cancelled);
    assert_eq!(rows(&rig), (0, 0));
}

#[tokio::test]
async fn forgetting_a_bus_drops_its_rows_without_asking_it_and_only_for_operators_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let forget = CacheDrop {
        forget_bus: Some("w1".into()),
        ..CacheDrop::default()
    };
    let refused = rig
        .coordinator
        .cache_drop(&person("local", false), &forget)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::PermissionDenied);
    rig.coordinator
        .cache_drop(&person("root", true), &forget)
        .await
        .unwrap();
    assert_eq!(rows(&rig).1, 0);
    assert!(engine.removed.lock().unwrap().is_empty());
    let audit = audit_of(&rig, "cache_forget_bus");
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["subject"], "w1");
}

async fn move_bus(rig: &Rig, id: &str, hostname: &str) {
    use busfactory_depot_core::backend::Backend;
    let mut bus = rig.backend.buses().await.unwrap().remove(0);
    rig.backend.remove_bus(&bus.id);
    bus.id = id.into();
    bus.hostname = hostname.into();
    rig.backend.add_bus_info(bus);
}

#[tokio::test]
async fn forgetting_a_bus_accepts_its_name_and_its_swarm_id_707() {
    for name in ["w1", "bus-abc"] {
        let (rig, engine) = destroy_rig(|_| {}).await;
        move_bus(&rig, "bus-abc", "w1").await;
        held(&rig, &engine, "one").await;
        assert_eq!(
            journal(&rig)
                .query_row("SELECT bus FROM cache_key_buses", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            "bus-abc"
        );
        let forget = CacheDrop {
            forget_bus: Some(name.into()),
            ..CacheDrop::default()
        };
        let done = rig
            .coordinator
            .cache_drop(&person("root", true), &forget)
            .await
            .unwrap();
        assert_eq!(done.volumes, 1, "{name}");
        assert_eq!(rows(&rig).1, 0, "{name}");
    }
}

#[tokio::test]
async fn forgetting_a_bus_nothing_matches_fails_and_changes_nothing_707() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let forget = CacheDrop {
        forget_bus: Some("nope".into()),
        ..CacheDrop::default()
    };
    let error = rig
        .coordinator
        .cache_drop(&person("root", true), &forget)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message.contains("nope"), "{}", error.message);
    assert_eq!(rows(&rig).1, 1);
    assert!(audit_of(&rig, "cache_forget_bus").is_empty());
}

#[tokio::test]
async fn dropping_by_pr_number_needs_the_repository_707() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let by_number = CacheDrop {
        pr: Some(42),
        ..CacheDrop::default()
    };
    let error = rig
        .coordinator
        .cache_drop(&person("local", false), &by_number)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(rows(&rig), (1, 1));
}

fn mark_destroying(rig: &Rig) {
    journal(rig)
        .execute(
            "UPDATE cache_keys SET state = 'destroying', destroy_reason = 'merged', destroy_started_ms = 1",
            [],
        )
        .unwrap();
}

async fn reopened(
    rig: Rig,
    engine: &Arc<Engine>,
) -> (Rig2, Arc<busfactory_depot::coordinator::Coordinator>) {
    reopened_with(
        rig,
        BTreeMap::from([("w1".to_string(), engine.clone() as Arc<dyn BusDocker>)]),
    )
    .await
}

async fn reopened_with(
    rig: Rig,
    buses: BTreeMap<String, Arc<dyn BusDocker>>,
) -> (Rig2, Arc<busfactory_depot::coordinator::Coordinator>) {
    let config = rig.coordinator.config().as_ref().clone();
    let Rig {
        dir,
        clock,
        backend,
        coordinator,
        stop,
        ..
    } = rig;
    stop.notify_one();
    drop(coordinator);
    let mut waited = 0;
    let coordinator = loop {
        match busfactory_depot::coordinator::Coordinator::open(
            config.clone(),
            None,
            backend.clone(),
            clock.clone(),
        ) {
            Ok(coordinator) => break coordinator,
            Err(e) if waited < 100 => {
                let _ = e;
                waited += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("{e}"),
        }
    };
    coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    ((dir, backend), coordinator)
}

type Rig2 = (
    tempfile::TempDir,
    Arc<busfactory_depot_core::fake::FakeBackend>,
);

#[tokio::test]
async fn a_restart_in_the_middle_of_a_destroy_still_cancels_the_passengers_and_never_places_new_ones_707(
) {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let running = started(&rig, &engine, "two", pr42()).await;
    let queued = rig
        .coordinator
        .submit(&rig::operator(), &keyed("three", &key42(), pr42()))
        .unwrap()
        .ticket_id;
    mark_destroying(&rig);
    let (running_passenger, queued_passenger) = (running.passenger, queued);
    let ((dir, _backend), again) = reopened(rig, &engine).await;
    again.reconcile().await.unwrap();
    again.cache_upkeep().await.unwrap();
    for _ in 0..4 {
        again.reconcile().await.unwrap();
        again.cache_upkeep().await.unwrap();
    }
    let state = |passenger| again.status(&rig::operator(), passenger).unwrap().state;
    assert_eq!(state(running_passenger), PassengerState::Cancelled);
    assert_eq!(state(queued_passenger), PassengerState::Cancelled);
    let db = Connection::open(dir.path().join("state").join("journal.sqlite")).unwrap();
    let left: i64 = db
        .query_row("SELECT COUNT(*) FROM cache_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    assert!(engine.volumes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_queued_passenger_on_a_destroying_key_is_never_placed_707() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    engine.failing.store(true, Ordering::SeqCst);
    let queued = rig
        .coordinator
        .submit(&rig::operator(), &keyed("late", &key42(), pr42()))
        .unwrap()
        .ticket_id;
    mark_destroying(&rig);
    for _ in 0..3 {
        rig.coordinator.reconcile().await.unwrap();
    }
    let name = busfactory_depot_core::backend::service_name("local", queued, 1);
    assert!(
        rig.backend.spec(&name).is_none(),
        "the passenger was placed"
    );
    assert_eq!(rig.state(queued), PassengerState::Queued);
}

#[tokio::test]
async fn a_destroy_lists_every_bus_and_stays_open_while_a_volume_of_the_key_remains_707() {
    let (rig, engine) = destroy_rig(|config| {
        config
            .fleet
            .bus_engines
            .insert("w2".into(), "tcp://127.0.0.1:1".into());
    })
    .await;
    held(&rig, &engine, "one").await;
    let stray = Arc::new(Engine::default());
    let volume = engine.volumes.lock().unwrap()[0].clone();
    stray.volumes.lock().unwrap().push(volume.clone());
    let mut buses = BTreeMap::new();
    buses.insert("w1".to_string(), engine.clone() as Arc<dyn BusDocker>);
    buses.insert("w2".to_string(), stray.clone() as Arc<dyn BusDocker>);
    rig.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert!(audit_of(&rig, "cache_destroyed").is_empty());
    let leftover = audit_of(&rig, "cache_destroy_leftover");
    assert_eq!(leftover.len(), 1, "{leftover:?}");
    assert_eq!(leftover[0]["detail"]["volumes"][0], format!("w2:{volume}"));
    rig.tick().await;
    assert!(stray.volumes.lock().unwrap().is_empty());
    assert_eq!(audit_of(&rig, "cache_destroyed").len(), 1);
    assert_eq!(rows(&rig), (0, 0));
}

#[tokio::test]
async fn a_labelled_volume_with_no_row_is_swept_away_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    engine
        .volumes
        .lock()
        .unwrap()
        .push("depot-keep-ghost-000000000000".into());
    rig.clock.advance(120_000);
    rig.tick().await;
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert_eq!(audit_of(&rig, "cache_orphan_removed").len(), 1);
}

fn forge_config(config: &mut DepotConfig, address: SocketAddr, dir: &std::path::Path) {
    let token = dir.join("forge.token");
    std::fs::write(&token, "readonly-token\n").unwrap();
    config.cache.forge = Some(Forge {
        api_url: format!("http://{address}"),
        token_file: token,
        interval_seconds: 120,
    });
}

async fn polled(answer: (u16, &str)) -> (Rig, Arc<Engine>, Arc<ForgeLog>) {
    let (address, forge) = forge_serve(HashMap::from([(
        "/repos/acme/widgets/pulls/42".to_string(),
        (answer.0, answer.1.to_string()),
    )]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let (rig, engine) = destroy_rig(|config| forge_config(config, address, dir.path())).await;
    std::mem::forget(dir);
    held(&rig, &engine, "one").await;
    rig.clock.advance(121_000);
    rig.tick().await;
    rig.tick().await;
    (rig, engine, forge)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_forge_poll_destroys_a_merged_pr_with_a_read_only_token_697() {
    let (rig, engine, forge) = polled((200, r#"{"state":"closed","merged":true}"#)).await;
    assert_eq!(rows(&rig), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
    let asked = forge.asked.lock().unwrap().clone();
    assert_eq!(asked[0].0, "/repos/acme/widgets/pulls/42");
    assert!(asked[0].1.contains("readonly-token"), "{asked:?}");
    let started = audit_of(&rig, "cache_destroy_started");
    assert_eq!(started[0]["detail"]["trigger"], "forge");
    assert_eq!(started[0]["detail"]["reason"], "merged");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_forge_poll_destroys_a_closed_unmerged_pr_too_697() {
    let (rig, _, _) = polled((200, r#"{"state":"closed","merged":false}"#)).await;
    assert_eq!(rows(&rig), (0, 0));
    assert_eq!(
        audit_of(&rig, "cache_destroy_started")[0]["detail"]["reason"],
        "closed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_pr_an_error_or_garbage_never_destroys_anything_697() {
    for answer in [
        (200, r#"{"state":"open","merged":false}"#),
        (500, "oops"),
        (404, "{}"),
        (200, "not json"),
        (200, r#"{}"#),
    ] {
        let (rig, engine, forge) = polled(answer).await;
        assert!(!forge.asked.lock().unwrap().is_empty(), "{answer:?}");
        assert_eq!(rows(&rig), (1, 1), "{answer:?}");
        assert_eq!(engine.volumes.lock().unwrap().len(), 1, "{answer:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_forge_is_asked_no_more_often_than_its_interval_697() {
    let (rig, _, forge) = polled((200, r#"{"state":"open","merged":false}"#)).await;
    let first = forge.asked.lock().unwrap().len();
    rig.clock.advance(30_000);
    rig.tick().await;
    assert_eq!(forge.asked.lock().unwrap().len(), first);
    rig.clock.advance(100_000);
    rig.tick().await;
    assert!(forge.asked.lock().unwrap().len() > first);
}

async fn with_a_dead_second_bus() -> (Rig, Arc<Engine>, Arc<Engine>) {
    let (rig, engine) = destroy_rig(|config| {
        config
            .fleet
            .bus_engines
            .insert("w2".into(), "tcp://127.0.0.1:1".into());
    })
    .await;
    held(&rig, &engine, "one").await;
    let dead = Arc::new(Engine::default());
    dead.unlistable.store(true, Ordering::SeqCst);
    let mut buses = BTreeMap::new();
    buses.insert("w1".to_string(), engine.clone() as Arc<dyn BusDocker>);
    buses.insert("w2".to_string(), dead.clone() as Arc<dyn BusDocker>);
    rig.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    (rig, engine, dead)
}

#[tokio::test]
async fn forgetting_a_bus_that_is_down_lets_a_destroy_finish_without_listing_it_707() {
    let (rig, engine, _dead) = with_a_dead_second_bus().await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert_eq!(rows(&rig).0, 1);
    assert!(audit_of(&rig, "cache_destroyed").is_empty());
    let forget = CacheDrop {
        forget_bus: Some("w2".into()),
        ..CacheDrop::default()
    };
    rig.coordinator
        .cache_drop(&person("root", true), &forget)
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
    assert_eq!(audit_of(&rig, "cache_destroyed").len(), 1);
}

#[tokio::test]
async fn a_bus_that_stays_down_past_the_grace_ends_the_destroy_with_an_unverified_audit_707() {
    let (rig, engine, _dead) = with_a_dead_second_bus().await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    rig.clock.advance(60_000);
    rig.tick().await;
    assert_eq!(rows(&rig).0, 1, "still inside the grace");
    assert!(audit_of(&rig, "cache_destroy_unverified").is_empty());
    rig.clock.advance(11 * 60_000);
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
    let unverified = audit_of(&rig, "cache_destroy_unverified");
    assert_eq!(unverified.len(), 1, "{unverified:?}");
    assert_eq!(unverified[0]["detail"]["buses"][0], "w2");
    assert_eq!(audit_of(&rig, "cache_destroyed").len(), 1);
}

fn both(engine: &Arc<Engine>, dead: &Arc<Engine>) -> BTreeMap<String, Arc<dyn BusDocker>> {
    BTreeMap::from([
        ("w1".to_string(), engine.clone() as Arc<dyn BusDocker>),
        ("w2".to_string(), dead.clone() as Arc<dyn BusDocker>),
    ])
}

fn audits(again: &busfactory_depot::coordinator::Coordinator, kind: &str) -> Vec<Value> {
    again
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kind)
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}

#[tokio::test]
async fn a_restart_after_forgetting_a_down_bus_still_finishes_the_destroy_697() {
    let (rig, engine, dead) = with_a_dead_second_bus().await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert_eq!(rows(&rig).0, 1);
    let forget = CacheDrop {
        forget_bus: Some("w2".into()),
        ..CacheDrop::default()
    };
    rig.coordinator
        .cache_drop(&person("root", true), &forget)
        .await
        .unwrap();
    let ((dir, _backend), again) = reopened_with(rig, both(&engine, &dead)).await;
    again.reconcile().await.unwrap();
    again.cache_upkeep().await.unwrap();
    assert_eq!(counts(dir.path()), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert_eq!(audits(&again, "cache_destroyed").len(), 1);
    assert!(audits(&again, "cache_destroy_unverified").is_empty());
}

#[tokio::test]
async fn a_restart_inside_the_grace_keeps_the_destroy_open_697() {
    let (rig, engine, dead) = with_a_dead_second_bus().await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    rig.clock.advance(60_000);
    let ((dir, _backend), again) = reopened_with(rig, both(&engine, &dead)).await;
    again.reconcile().await.unwrap();
    again.cache_upkeep().await.unwrap();
    assert_eq!(counts(dir.path()).0, 1);
    assert!(audits(&again, "cache_destroy_unverified").is_empty());
    assert!(audits(&again, "cache_destroyed").is_empty());
}

#[tokio::test]
async fn a_restart_past_the_grace_ends_the_destroy_with_an_unverified_audit_697() {
    let (rig, engine, dead) = with_a_dead_second_bus().await;
    rig.coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    rig.clock.advance(11 * 60_000);
    let ((dir, _backend), again) = reopened_with(rig, both(&engine, &dead)).await;
    again.reconcile().await.unwrap();
    again.cache_upkeep().await.unwrap();
    assert_eq!(counts(dir.path()), (0, 0));
    let unverified = audits(&again, "cache_destroy_unverified");
    assert_eq!(unverified.len(), 1, "{unverified:?}");
    assert_eq!(unverified[0]["detail"]["buses"][0], "w2");
    assert_eq!(audits(&again, "cache_destroyed").len(), 1);
}

#[tokio::test]
async fn a_bus_forgotten_by_name_that_comes_back_is_checked_on_later_destroys_697() {
    let (rig, engine, dead) = with_a_dead_second_bus().await;
    let closed = |pr| CacheDrop {
        reason: Some("closed".into()),
        ..merged(pr)
    };
    rig.coordinator
        .cache_drop(&person("local", false), &closed(42))
        .await
        .unwrap();
    let forget = CacheDrop {
        forget_bus: Some("w2".into()),
        ..CacheDrop::default()
    };
    rig.coordinator
        .cache_drop(&person("root", true), &forget)
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(rows(&rig), (0, 0));
    held(&rig, &engine, "two").await;
    let volume = engine.volumes.lock().unwrap()[0].clone();
    rig.backend.add_bus(
        "w2",
        busfactory_depot_core::ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 << 30,
        },
    );
    dead.unlistable.store(false, Ordering::SeqCst);
    dead.volumes.lock().unwrap().push(volume.clone());
    rig.coordinator
        .cache_drop(&person("local", false), &closed(42))
        .await
        .unwrap();
    rig.tick().await;
    rig.tick().await;
    assert!(
        dead.removed.lock().unwrap().contains(&volume),
        "the returned bus was never listed"
    );
    assert_eq!(audit_of(&rig, "cache_destroy_leftover").len(), 1);
}
