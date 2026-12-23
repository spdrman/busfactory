#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_devq::auth::Principal;
use busfactory_devq::cleanup::{ImageInfo, Janitor, NodeDocker, Policy, Resource};
use busfactory_devq_core::api::CacheDrop;
use busfactory_devq_core::config::{DevqConfig, Forge};
use busfactory_devq_core::{ErrorCode, JobRequest, JobState};
use rig::{request, rig_with, Attempt, Rig};
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Engine {
    volumes: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    failing: AtomicBool,
}

#[async_trait]
impl NodeDocker for Engine {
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

async fn destroy_rig(extra: impl FnOnce(&mut DevqConfig)) -> (Rig, Arc<Engine>) {
    let rig = rig_with(|config, _| {
        config
            .pool
            .node_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
        extra(config);
    })
    .await;
    let engine = Arc::new(Engine::default());
    rig.coordinator.set_janitor(Janitor {
        nodes: BTreeMap::from([("w1".to_string(), engine.clone() as Arc<dyn NodeDocker>)]),
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            pool_repos: Vec::new(),
        },
    });
    (rig, engine)
}

fn keyed(id: &str, key: &str, extra: Value) -> JobRequest {
    let mut body = serde_json::to_value(request(id, &[])).unwrap();
    body["cache_key"] = json!(key);
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn pr42() -> Value {
    json!({"pr": 42, "repo": "acme/widgets"})
}

async fn started(rig: &Rig, engine: &Engine, id: &str, extra: Value) -> Attempt {
    let a = rig.start(keyed(id, "pr-42", extra)).await;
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
    let db = journal(rig);
    let count = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    (count("cache_keys"), count("cache_key_nodes"))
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
    assert_eq!(
        (done.keys, done.volumes, done.bytes),
        (vec!["pr-42".to_string()], 1, 5000)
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
    assert_eq!(finished[0]["subject"], "pr-42");
}

#[tokio::test]
async fn queued_and_running_jobs_of_the_key_are_cancelled_first_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let running = started(&rig, &engine, "two", pr42()).await;
    let queued = rig
        .coordinator
        .submit(&rig::operator(), &keyed("three", "pr-42", pr42()))
        .unwrap()
        .job_id;
    let done = rig
        .coordinator
        .cache_drop(&person("local", false), &merged(42))
        .await
        .unwrap();
    assert_eq!(done.jobs_cancelled, 2);
    for _ in 0..4 {
        rig.tick().await;
    }
    assert_eq!(rig.state(running.job), JobState::Cancelled);
    assert_eq!(rig.state(queued), JobState::Cancelled);
    let reason = rig.status(queued).reason.unwrap_or_default();
    assert!(
        reason.contains("cache key destroyed: PR #42 merged"),
        "{reason}"
    );
    assert_eq!(rows(&rig), (0, 0));
    assert!(engine.volumes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_that_does_not_answer_keeps_the_key_destroying_until_it_does_697() {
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
        .submit(&rig::operator(), &keyed("again", "pr-42", pr42()))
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
        .submit(&rig::operator(), &keyed("two", "pr-42", pr42()))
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
        .submit(&rig::operator(), &keyed("two", "pr-42", pr42()))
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
    assert_eq!(rig.state(running.job), JobState::Cancelled);
    assert_eq!(rows(&rig), (0, 0));
}

#[tokio::test]
async fn forgetting_a_node_drops_its_rows_without_asking_it_and_only_for_operators_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    held(&rig, &engine, "one").await;
    let forget = CacheDrop {
        forget_node: Some("w1".into()),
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
    let audit = audit_of(&rig, "cache_forget_node");
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["subject"], "w1");
}

#[tokio::test]
async fn a_labelled_volume_with_no_row_is_swept_away_697() {
    let (rig, engine) = destroy_rig(|_| {}).await;
    engine
        .volumes
        .lock()
        .unwrap()
        .push("devq-keep-ghost-000000000000".into());
    rig.clock.advance(120_000);
    rig.tick().await;
    assert!(engine.volumes.lock().unwrap().is_empty());
    assert_eq!(audit_of(&rig, "cache_orphan_removed").len(), 1);
}

fn forge_config(config: &mut DevqConfig, address: SocketAddr, dir: &std::path::Path) {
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
