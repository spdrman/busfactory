#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::client::HttpClient;
use busfactory_depot::commands::stage_workspace;
use busfactory_depot_core::api::StageResponse;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::luggage::{pack, PackOptions};
use busfactory_depot_core::{DepotError, ErrorCode};
use rig::{rig_with, Rig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const BIG: usize = 48 * 1024 * 1024;

fn client_config(rig: &Rig) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    config
}

fn noise(bytes: usize, seed: u64) -> Vec<u8> {
    let mut state = seed
        .wrapping_mul(2)
        .wrapping_add(1)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (0..bytes)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn tree(dir: &Path, name: &str, seed: u64, bytes: usize) -> PathBuf {
    let tree = dir.join(name);
    std::fs::create_dir_all(&tree).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&tree)
        .status()
        .unwrap()
        .success());
    std::fs::write(tree.join("input"), noise(bytes, seed)).unwrap();
    tree
}

fn packed(dir: &Path, tree: &Path) -> (busfactory_depot_core::luggage::LuggageManifest, PathBuf) {
    let archive = dir.join(format!(
        "{}.tar.zst",
        tree.file_name().unwrap().to_string_lossy()
    ));
    let packed = pack(
        tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
            no_git: false,
        },
    )
    .unwrap();
    (packed.manifest, archive)
}

async fn hold_slots(rig: &Rig, count: usize) {
    let token = std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string();
    for slot in 0..count {
        let hold = futures_util::stream::unfold(0u8, |sent| async move {
            if sent == 0 {
                let length = (16u64 * 1024 * 1024).to_be_bytes().to_vec();
                return Some((Ok::<_, std::io::Error>(length), 1));
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            Some((Ok(vec![0u8]), 1))
        });
        tokio::spawn(
            rig.http
                .put(format!("{}/v1/luggage/{:064x}", rig.url, slot + 1))
                .bearer_auth(token.clone())
                .header("depot-protocol", "3")
                .body(reqwest::Body::wrap_stream(hold))
                .send(),
        );
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn staging_config(rig: &Rig, tree: &Path) -> DepotConfig {
    let mut config = client_config(rig);
    config.client.workspace_roots = vec![tree.to_path_buf()];
    config
}

async fn many_clients_all_succeed(slots: u32, clients: usize) {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = slots).await;
    let mut runs = Vec::new();
    for n in 0..clients {
        let tree = tree(rig.dir.path(), &format!("tree{n}"), n as u64 + 7, BIG);
        let config = staging_config(&rig, &tree);
        runs.push(tokio::spawn(async move {
            let client = HttpClient::connect(&config).unwrap();
            stage_workspace(&client, &config, tree).await
        }));
    }
    for run in runs {
        let digest = run.await.unwrap().unwrap();
        assert!(rig.coordinator.has_luggage("local", &digest).unwrap());
    }
}

#[tokio::test]
async fn a_big_upload_refused_while_it_is_sent_ends_as_quota_exceeded_with_one_slot() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    hold_slots(&rig, 1).await;
    let tree = tree(rig.dir.path(), "big", 1, BIG);
    let (manifest, archive) = packed(rig.dir.path(), &tree);
    let client = HttpClient::connect(&client_config(&rig)).unwrap();

    let refused = client.stage(&manifest, &archive).await.unwrap_err();

    assert_eq!(
        refused.code,
        ErrorCode::QuotaExceeded,
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("max_concurrent_staging is 1"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_big_upload_refused_while_it_is_sent_ends_as_quota_exceeded_with_four_slots() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 4).await;
    hold_slots(&rig, 4).await;
    let tree = tree(rig.dir.path(), "big", 2, BIG);
    let (manifest, archive) = packed(rig.dir.path(), &tree);
    let client = HttpClient::connect(&client_config(&rig)).unwrap();

    let refused = client.stage(&manifest, &archive).await.unwrap_err();

    assert_eq!(
        refused.code,
        ErrorCode::QuotaExceeded,
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("max_concurrent_staging is 4"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn an_older_client_sending_a_big_body_into_busy_slots_still_reads_the_refusal() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    hold_slots(&rig, 1).await;
    let mut conn = TcpStream::connect(rig.url.trim_start_matches("http://"))
        .await
        .unwrap();
    conn.write_all(
        format!(
            "PUT /v1/luggage/{} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {}\r\ndepot-protocol: 3\r\ncontent-length: {BIG}\r\n\r\n",
            "c".repeat(64),
            token(&rig)
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    for piece in noise(BIG, 3).chunks(64 * 1024) {
        conn.write_all(piece)
            .await
            .expect("the coordinator must keep reading until it has answered");
    }
    let mut answer = Vec::new();
    conn.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.starts_with("HTTP/1.1 429"), "{text}");
    assert!(text.contains("max_concurrent_staging is 1"), "{text}");
}

#[tokio::test]
async fn an_older_client_upload_into_free_slots_is_still_stored() {
    let rig = rig_with(|_, _| {}).await;
    let tree = tree(rig.dir.path(), "plain", 4, 1024 * 1024);
    let (manifest, archive) = packed(rig.dir.path(), &tree);
    let token = std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string();
    let json = serde_json::to_vec(&manifest).unwrap();
    let mut body = (json.len() as u64).to_be_bytes().to_vec();
    body.extend(json);
    body.extend(std::fs::read(&archive).unwrap());

    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(token)
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 200);
    let staged: StageResponse = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
    assert!(!staged.already_present);
    assert!(rig
        .coordinator
        .has_luggage("local", &staged.digest)
        .unwrap());
}

#[tokio::test]
async fn more_clients_than_one_slot_all_end_up_staged() {
    many_clients_all_succeed(1, 4).await;
}

#[tokio::test]
async fn more_clients_than_four_slots_all_end_up_staged() {
    many_clients_all_succeed(4, 8).await;
}

#[tokio::test]
async fn slots_that_stay_busy_end_as_quota_exceeded_naming_the_limit() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    hold_slots(&rig, 1).await;
    let tree = tree(rig.dir.path(), "waits", 5, BIG);
    let config = staging_config(&rig, &tree);
    let client = HttpClient::connect(&config).unwrap();

    let refused = stage_workspace(&client, &config, tree).await.unwrap_err();

    assert_eq!(
        refused.code,
        ErrorCode::QuotaExceeded,
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("max_concurrent_staging is 1"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn luggage_the_coordinator_already_has_is_not_sent_again() {
    let rig = rig_with(|_, _| {}).await;
    let shared = tree(rig.dir.path(), "shared", 6, BIG);
    let (_, archive) = packed(rig.dir.path(), &shared);
    let archive_bytes = std::fs::metadata(&archive).unwrap().len();
    let (url, sent) = throttled(&rig, 1 << 30).await;
    let mut config = staging_config(&rig, &shared);
    config.client.url = url;
    let client = HttpClient::connect(&config).unwrap();

    let first = stage_workspace(&client, &config, shared.clone())
        .await
        .unwrap();
    let after_first = sent.load(Ordering::Relaxed);
    let second = stage_workspace(&client, &config, shared).await.unwrap();

    assert_eq!(first, second);
    assert!(after_first >= archive_bytes);
    assert!(sent.load(Ordering::Relaxed) - after_first < archive_bytes / 100);
}

fn token(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string()
}

async fn put(rig: &Rig, digest: &str, body: Vec<u8>) -> (u16, String) {
    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{digest}", rig.url))
        .bearer_auth(token(rig))
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();
    (answer.status().as_u16(), answer.text().await.unwrap())
}

async fn throttled(rig: &Rig, bytes_per_second: usize) -> (String, Arc<AtomicU64>) {
    let upstream = rig.url.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicU64::new(0));
    let counted = sent.clone();
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let server = TcpStream::connect(&upstream).await.unwrap();
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = server.into_split();
            let counted = counted.clone();
            tokio::spawn(async move {
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    let n = from_client.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        let _ = to_server.shutdown().await;
                        return;
                    }
                    counted.fetch_add(n as u64, Ordering::Relaxed);
                    if to_server.write_all(&chunk[..n]).await.is_err() {
                        return;
                    }
                    if n > 4096 {
                        tokio::time::sleep(Duration::from_secs_f64(
                            n as f64 / bytes_per_second as f64,
                        ))
                        .await;
                    }
                }
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
            });
        }
    });
    (url, sent)
}

#[tokio::test]
async fn a_refused_client_is_not_blocked_by_its_own_question() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    let digest = "d".repeat(64);
    put(&rig, &digest, Vec::new()).await;
    let hold = futures_util::stream::unfold(0u8, |sent| async move {
        if sent == 0 {
            return Some((Ok::<_, std::io::Error>(vec![0u8]), 1));
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        None
    });
    let held = tokio::spawn(
        rig.http
            .put(format!("{}/v1/luggage/{}", rig.url, "e".repeat(64)))
            .bearer_auth(token(&rig))
            .header("depot-protocol", "3")
            .body(reqwest::Body::wrap_stream(hold))
            .send(),
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let refused = put(&rig, &digest, vec![0u8; 100]).await;
    assert_eq!(refused.0, 429);
    held.abort();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let again = put(&rig, &digest, Vec::new()).await;
    assert_eq!(again.0, 400);
}

async fn crowd(slots: u32, clients: usize, bytes: usize) {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = slots).await;
    let mut trees = Vec::new();
    for n in 0..clients {
        trees.push(tree(
            rig.dir.path(),
            &format!("tree{n}"),
            n as u64 * 2 + 1001,
            bytes,
        ));
    }
    let mut runs = Vec::new();
    for tree in trees {
        let config = staging_config(&rig, &tree);
        runs.push(tokio::spawn(async move {
            let client = HttpClient::connect(&config).unwrap();
            let end = stage_workspace(&client, &config, tree).await;
            end
        }));
    }
    let mut failed = 0;
    for run in runs {
        let end = run.await.unwrap();
        failed += usize::from(end.is_err());
    }
    assert_eq!(failed, 0, "{failed} of {clients} failed");
}

async fn slow_twins(clients: usize) {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 4).await;
    let shared = tree(rig.dir.path(), "shared", 6, 16 * 1024 * 1024);
    let (url, _) = throttled(&rig, 200 * 1024).await;
    let mut runs = Vec::new();
    for _ in 0..clients {
        let mut config = staging_config(&rig, &shared);
        config.client.url = url.clone();
        let root = shared.clone();
        runs.push(tokio::spawn(async move {
            let client = HttpClient::connect(&config).unwrap();
            stage_workspace(&client, &config, root).await
        }));
    }
    let mut failed = 0;
    for run in runs {
        let end = run.await.unwrap();
        failed += usize::from(end.is_err());
    }
    assert_eq!(failed, 0, "{failed} of {clients} failed with slots free");
}

#[tokio::test]
async fn four_identical_uploads_slower_than_a_minute_all_end_up_staged() {
    slow_twins(4).await;
}

#[tokio::test]
async fn slow_refused_bodies_do_not_use_up_the_connections() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    hold_slots(&rig, 1).await;
    let mut conns = Vec::new();
    for _ in 0..255 {
        let mut conn = TcpStream::connect(rig.url.trim_start_matches("http://"))
            .await
            .unwrap();
        conn.write_all(format!("PUT /v1/luggage/{} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {}\r\ndepot-protocol: 3\r\ncontent-length: 900000000\r\n\r\nabc", "a".repeat(64), token(&rig)).as_bytes()).await.unwrap();
        conns.push(conn);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let health = tokio::time::timeout(
        Duration::from_secs(10),
        reqwest::Client::new()
            .get(format!("{}/v1/health", rig.url))
            .bearer_auth(token(&rig))
            .header("depot-protocol", "3")
            .send(),
    )
    .await;
    assert!(health.is_ok());
}

#[tokio::test]
async fn crowd_of_sixteen_small_on_one_slot() {
    crowd(1, 16, 4 * 1024 * 1024).await;
}

struct Old {
    url: String,
    busy: Arc<AtomicBool>,
    refuse_real: Arc<AtomicUsize>,
    drop_all: Arc<AtomicBool>,
    dir: tempfile::TempDir,
}

impl Old {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let old = Old {
            url: format!("http://{}", listener.local_addr().unwrap()),
            busy: Arc::default(),
            refuse_real: Arc::default(),
            drop_all: Arc::default(),
            dir: tempfile::tempdir().unwrap(),
        };
        let (busy, refuse_real, drop_all) = (
            old.busy.clone(),
            old.refuse_real.clone(),
            old.drop_all.clone(),
        );
        tokio::spawn(async move {
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    return;
                };
                let (busy, refuse_real, drop_all) =
                    (busy.clone(), refuse_real.clone(), drop_all.clone());
                tokio::spawn(async move {
                    let _ = answer_like_0_4_2(conn, busy, refuse_real, drop_all).await;
                });
            }
        });
        old
    }

    fn config(&self) -> DepotConfig {
        let token = self.dir.path().join("token");
        std::fs::write(&token, "token").unwrap();
        let mut config = DepotConfig::default();
        config.client.url = self.url.clone();
        config.client.token_file = Some(token);
        config
    }
}

async fn reply(conn: &mut TcpStream, status: &str, error: Option<DepotError>, ok: Option<String>) {
    let body = match (error, ok) {
        (Some(error), _) => serde_json::to_string(&error).unwrap(),
        (None, Some(body)) => body,
        (None, None) => String::new(),
    };
    let text = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(text.as_bytes()).await;
}

async fn answer_like_0_4_2(
    mut conn: TcpStream,
    busy: Arc<AtomicBool>,
    refuse_real: Arc<AtomicUsize>,
    drop_all: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = conn.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&chunk[..n]);
        if let Some(at) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    if drop_all.load(Ordering::Relaxed) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&head[..end]).to_lowercase();
    let length: usize = text
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    let digest = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|path| path.rsplit('/').next())
        .unwrap_or_default()
        .to_string();
    let probe = length == 0;
    let refuse = busy.load(Ordering::Relaxed)
        || (!probe
            && refuse_real
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok());
    if refuse {
        let error = DepotError::new(
            ErrorCode::QuotaExceeded,
            "too many uploads at once (limits.max_concurrent_staging is 4); try again shortly",
        );
        reply(&mut conn, "429 Too Many Requests", Some(error), None).await;
        return Ok(());
    }
    if probe {
        let error = DepotError::new(
            ErrorCode::LuggageInvalid,
            "the upload ended inside the manifest",
        );
        reply(&mut conn, "400 Bad Request", Some(error), None).await;
        return Ok(());
    }
    let mut left = length.saturating_sub(head.len() - end);
    while left > 0 {
        let n = conn.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        left = left.saturating_sub(n);
    }
    let staged = serde_json::to_string(&StageResponse {
        digest,
        already_present: false,
    })
    .unwrap();
    reply(&mut conn, "200 OK", None, Some(staged)).await;
    Ok(())
}

#[tokio::test]
async fn a_0_4_2_coordinator_with_busy_slots_still_ends_as_quota_exceeded() {
    let old = Old::start().await;
    old.busy.store(true, Ordering::Relaxed);
    let tree = tree(old.dir.path(), "tree", 8, BIG);
    let (manifest, archive) = packed(old.dir.path(), &tree);
    let client = HttpClient::connect(&old.config()).unwrap();

    let refused = client.stage(&manifest, &archive).await.unwrap_err();

    assert_eq!(
        refused.code,
        ErrorCode::QuotaExceeded,
        "{}",
        refused.message
    );
    assert!(refused.message.contains("max_concurrent_staging is 4"));
}

#[tokio::test]
async fn a_0_4_2_coordinator_with_free_slots_takes_the_upload() {
    let old = Old::start().await;
    let tree = tree(old.dir.path(), "tree", 9, 1024 * 1024);
    let (manifest, archive) = packed(old.dir.path(), &tree);
    let client = HttpClient::connect(&old.config()).unwrap();

    let staged = client.stage(&manifest, &archive).await.unwrap();

    assert_eq!(staged.digest, manifest.digest());
}

#[tokio::test]
async fn a_0_4_2_coordinator_that_refuses_mid_send_once_gets_the_luggage_on_the_next_try() {
    let old = Old::start().await;
    old.refuse_real.store(1, Ordering::Relaxed);
    let tree = tree(old.dir.path(), "tree", 10, BIG);
    let mut config = old.config();
    config.client.workspace_roots = vec![tree.clone()];
    let client = HttpClient::connect(&config).unwrap();

    let digest = stage_workspace(&client, &config, tree).await.unwrap();

    assert_eq!(digest.len(), 64);
}

#[tokio::test]
async fn a_coordinator_that_drops_the_connection_keeps_the_unreachable_message() {
    let old = Old::start().await;
    old.drop_all.store(true, Ordering::Relaxed);
    let tree = tree(old.dir.path(), "tree", 11, 1024 * 1024);
    let (manifest, archive) = packed(old.dir.path(), &tree);
    let client = HttpClient::connect(&old.config()).unwrap();

    let failed = client.stage(&manifest, &archive).await.unwrap_err();

    assert_eq!(failed.code, ErrorCode::CoordinatorUnavailable);
    assert!(
        failed.message.starts_with("cannot reach the coordinator"),
        "{}",
        failed.message
    );
}

#[tokio::test]
async fn a_coordinator_that_is_not_listening_keeps_the_unreachable_message() {
    let old = Old::start().await;
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = old.config();
    config.client.url = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let tree = tree(old.dir.path(), "tree", 12, 1024 * 1024);
    let (manifest, archive) = packed(old.dir.path(), &tree);
    let client = HttpClient::connect(&config).unwrap();

    let failed = client.stage(&manifest, &archive).await.unwrap_err();

    assert_eq!(failed.code, ErrorCode::CoordinatorUnavailable);
    assert!(
        failed.message.starts_with("cannot reach the coordinator"),
        "{}",
        failed.message
    );
}
