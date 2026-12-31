#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_depot::client::HttpClient;
use busfactory_depot::commands::stage_workspace;
use busfactory_depot_core::config::DepotConfig;
use rig::rig_with;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_log() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

fn logged(text: &str) -> Vec<String> {
    CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_owned)
            .collect()
    })
}

fn token(rig: &rig::Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string()
}

async fn put(rig: &rig::Rig, digest: &str, body: Vec<u8>) -> reqwest::Response {
    rig.http
        .put(format!("{}/v1/luggage/{digest}", rig.url))
        .bearer_auth(token(rig))
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap()
}

async fn hold_slot(rig: &rig::Rig) {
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
            .put(format!("{}/v1/luggage/{:064x}", rig.url, 1))
            .bearer_auth(token(rig))
            .header("depot-protocol", "3")
            .body(reqwest::Body::wrap_stream(hold))
            .send(),
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn small_tree(dir: &Path) -> PathBuf {
    let tree = dir.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&tree)
        .status()
        .unwrap()
        .success());
    std::fs::write(tree.join("input"), b"hello").unwrap();
    tree
}

async fn refusing_coordinator(retry_after: u64) -> (String, Arc<Mutex<Vec<Instant>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let puts = Arc::new(Mutex::new(Vec::new()));
    let seen = puts.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut conn, _)) = listener.accept().await else {
                return;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match conn.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                if head.starts_with(b"PUT ") {
                    seen.lock().unwrap().push(Instant::now());
                }
                let body = r#"{"code":"quota_exceeded","message":"too many uploads at once","retryable":true}"#;
                let text = format!(
                    "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\nretry-after: {retry_after}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(text.as_bytes()).await;
            });
        }
    });
    (url, puts)
}

async fn stage_for(url: &str, window: Duration) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let tree = small_tree(dir.path());
    let token_file = dir.path().join("token");
    std::fs::write(&token_file, "token").unwrap();
    let mut config = DepotConfig::default();
    config.client.url = url.to_string();
    config.client.token_file = Some(token_file);
    config.client.workspace_roots = vec![tree.clone()];
    let client = HttpClient::connect(&config).unwrap();
    tokio::time::timeout(window, stage_workspace(&client, &config, tree))
        .await
        .is_ok()
}

#[tokio::test]
async fn a_busy_upload_answer_names_a_short_wait_in_header_and_body_955() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    hold_slot(&rig).await;

    let refused = put(&rig, &format!("{:064x}", 2), Vec::new()).await;

    assert_eq!(refused.status().as_u16(), 429);
    let header: u64 = refused
        .headers()
        .get("retry-after")
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=10).contains(&header), "Retry-After {header}");
    let body: serde_json::Value = serde_json::from_str(&refused.text().await.unwrap()).unwrap();
    assert_eq!(body["code"], "quota_exceeded");
    assert_eq!(body["retry_after_seconds"], header, "{body}");
}

#[tokio::test]
async fn a_probe_for_luggage_the_coordinator_lacks_is_not_logged_as_refused_955() {
    capture_log();
    let rig = rig_with(|_, _| {}).await;

    let miss = put(&rig, &format!("{:064x}", 3), Vec::new()).await;

    assert_eq!(miss.status().as_u16(), 400);
    let body: serde_json::Value = serde_json::from_str(&miss.text().await.unwrap()).unwrap();
    assert_eq!(body["code"], "luggage_invalid");
    assert_eq!(body["message"], "the upload ended inside the manifest");
    let refused = logged("request refused");
    assert!(refused.is_empty(), "{refused:?}");
}

#[tokio::test]
async fn an_upload_cut_inside_the_manifest_logs_who_and_how_many_bytes_955() {
    capture_log();
    let rig = rig_with(|_, _| {}).await;
    let mut body = 100u64.to_be_bytes().to_vec();
    body.extend_from_slice(b"{\"entries\"");

    let cut = put(&rig, &format!("{:064x}", 4), body.clone()).await;

    assert_eq!(cut.status().as_u16(), 400);
    let lines = logged("received_bytes");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("principal="), "{lines:?}");
    assert!(
        lines[0].contains(&format!("received_bytes={}", body.len())),
        "{lines:?}"
    );
}

#[tokio::test]
async fn the_stage_loop_waits_at_least_the_retry_after_between_tries_955() {
    let (url, puts) = refusing_coordinator(3).await;

    stage_for(&url, Duration::from_millis(7500)).await;

    let times = puts.lock().unwrap().clone();
    assert!(!times.is_empty());
    for pair in times.windows(2) {
        let gap = pair[1] - pair[0];
        assert!(gap >= Duration::from_millis(2900), "{gap:?} between PUTs");
    }
}

#[tokio::test]
async fn one_submit_against_taken_slots_sends_a_handful_of_puts_955() {
    let (url, puts) = refusing_coordinator(2).await;

    stage_for(&url, Duration::from_secs(11)).await;

    let sent = puts.lock().unwrap().len();
    assert!(sent <= 6, "{sent} PUTs in 11 s");
}

#[tokio::test(start_paused = true)]
async fn a_huge_retry_after_does_not_keep_the_stage_loop_past_the_reconnect_limit_955() {
    let (url, puts) = refusing_coordinator(86_400).await;

    let gave_up = stage_for(&url, Duration::from_secs(75)).await;

    assert!(gave_up, "still waiting after 75 s");
    let sent = puts.lock().unwrap().len();
    assert!((1..=3).contains(&sent), "{sent} PUTs");
}
