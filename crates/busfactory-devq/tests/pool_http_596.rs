#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};

use busfactory_devq::client::HttpClient;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::DevqConfig;
use pool_rig::{pool, size, token};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn logged() -> String {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    let log = LOG.get_or_init(|| {
        let log: Arc<Mutex<Vec<u8>>> = Arc::default();
        let sink = log.clone();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Capture(sink.clone()))
            .init();
        log
    });
    String::from_utf8_lossy(&log.lock().unwrap()).into_owned()
}

async fn send(address: SocketAddr, method: &str, path: &str, who: &str, body: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: pool\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        token(who),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_can_ask_for_the_pool_status_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    pool.submit("a", 2);
    pool.tick().await;
    let address = pool.serve().await;
    let file = pool.dir.path().join("alice.token");
    std::fs::write(&file, token("op")).unwrap();
    let mut config = DevqConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    let status = HttpClient::connect(&config)
        .unwrap()
        .pool_status()
        .await
        .unwrap();
    assert_eq!(status.queue.get("running"), Some(&1));
    assert_eq!(status.workers.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pool_status_is_for_operators_only_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    let address = pool.serve().await;
    let denied = send(address, "GET", "/v1/pool", "alice", "").await;
    assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");
    let allowed = send(address, "GET", "/v1/pool", "op", "").await;
    assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_are_prometheus_text_for_operators_only_596() {
    let pool = pool(&[("w1", size(4, 8))]);
    pool.submit("a", 2);
    pool.tick().await;
    let address = pool.serve().await;

    let denied = send(address, "GET", "/metrics", "alice", "").await;
    assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");

    let allowed = send(address, "GET", "/metrics", "op", "").await;
    assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
    assert!(allowed.contains("text/plain"), "{allowed}");
    assert!(
        allowed.contains("devq_queue_jobs{state=\"running\"} 1"),
        "{allowed}"
    );
    assert!(
        allowed.contains("devq_worker_capacity_cpus{worker=\"w1\"} 4"),
        "{allowed}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_request_is_logged_with_what_was_wrong_596() {
    logged();
    let pool = pool(&[("w1", size(4, 8))]);
    let address = pool.serve().await;
    let reply = send(
        address,
        "POST",
        "/v1/jobs",
        "alice",
        "{\"nonsense_field_596\": 1}",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    let text = logged();
    let line = text
        .lines()
        .find(|l| l.contains("request refused"))
        .unwrap_or_else(|| panic!("nothing logged: {text}"));
    assert!(line.contains("nonsense_field_596"), "{line}");
}
