#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;

use busfactory_depot::audit::{Entry, Posted};
use busfactory_depot::client::HttpClient;
use busfactory_depot_core::config::DepotConfig;
use fleet_rig::{fleet, token};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

fn client(fleet: &fleet_rig::Fleet, address: SocketAddr, who: &str) -> HttpClient {
    let file = fleet.dir.path().join(format!("{who}.token"));
    std::fs::write(&file, token(who)).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    HttpClient::connect(&config).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_audit_is_for_operators_only_663() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    assert!(send(address, "GET", "/v1/audit?since_ms=0", "alice", "")
        .await
        .starts_with("HTTP/1.1 403"));
    let allowed = send(address, "GET", "/v1/audit?since_ms=0", "op", "").await;
    assert!(
        allowed.starts_with("HTTP/1.1 200") && allowed.contains("\"start\""),
        "{allowed}"
    );
    let body = r#"{"kind":"bus_remove","subject":"MARS","detail":{}}"#;
    assert!(send(address, "POST", "/v1/audit", "alice", body)
        .await
        .starts_with("HTTP/1.1 403"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bus_change_posted_by_the_client_is_read_back_with_the_operator_as_actor_663() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let op = client(&fleet, address, "op");
    op.post_audit(&Posted {
        kind: "bus_remove".into(),
        subject: "MARS".into(),
        detail: json!({"dropped_from_expected": false}),
    })
    .await
    .unwrap();
    let all: Vec<Entry> = op.audit(0).await.unwrap();
    let last = all.last().unwrap();
    assert_eq!(
        (
            last.kind.as_str(),
            last.subject.as_str(),
            last.actor.as_str()
        ),
        ("bus_remove", "MARS", "op")
    );
    let later = op.audit(last.at_ms + 1).await.unwrap();
    assert!(later.iter().all(|e| e.at_ms > last.at_ms));
}
