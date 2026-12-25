#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};

use busfactory_depot::client::HttpClient;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use fleet_rig::{fleet, size, token};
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
        "{method} {path} HTTP/1.1\r\nHost: fleet\r\ndepot-protocol: 3\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        token(who),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_can_ask_for_the_fleet_status_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    fleet.submit("a", 2);
    fleet.tick().await;
    let address = fleet.serve().await;
    let file = fleet.dir.path().join("alice.token");
    std::fs::write(&file, token("op")).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    let status = HttpClient::connect(&config)
        .unwrap()
        .fleet_status()
        .await
        .unwrap();
    assert_eq!(status.queue.get("running"), Some(&1));
    assert_eq!(status.buses.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fleet_status_is_for_operators_only_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    let address = fleet.serve().await;
    let denied = send(address, "GET", "/v1/fleet", "alice", "").await;
    assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");
    let allowed = send(address, "GET", "/v1/fleet", "op", "").await;
    assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_are_prometheus_text_for_operators_only_596() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    fleet.submit("a", 2);
    fleet.tick().await;
    let address = fleet.serve().await;

    let denied = send(address, "GET", "/metrics", "alice", "").await;
    assert!(denied.starts_with("HTTP/1.1 403"), "{denied}");

    let allowed = send(address, "GET", "/metrics", "op", "").await;
    assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
    assert!(allowed.contains("text/plain"), "{allowed}");
    assert!(
        allowed.contains("depot_queue_passengers{state=\"running\"} 1"),
        "{allowed}"
    );
    assert!(
        allowed.contains("depot_bus_capacity_cpus{bus=\"w1\"} 4"),
        "{allowed}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_request_is_logged_with_what_was_wrong_596() {
    logged();
    let fleet = fleet(&[("w1", size(4, 8))]);
    let address = fleet.serve().await;
    let reply = send(
        address,
        "POST",
        "/v1/passengers",
        "alice",
        "{\"nonsense_field_596\": 1}",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    let text = logged();
    let line = text
        .lines()
        .find(|l| l.contains("request refused") && l.contains("path=/v1/passengers"))
        .unwrap_or_else(|| panic!("nothing logged: {text}"));
    assert!(line.contains("nonsense_field_596"), "{line}");
}
