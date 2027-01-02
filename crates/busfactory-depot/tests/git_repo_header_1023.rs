#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;

use busfactory_depot::client::HttpClient;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use fleet_rig::{fleet, request, size, token};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn send(address: SocketAddr, header: &[u8], body: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let mut raw = format!(
        "POST /v1/passengers HTTP/1.1\r\nHost: fleet\r\ndepot-protocol: 3\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        token("alice"),
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(b"x-busfactory-repo: ");
    raw.extend_from_slice(header);
    raw.extend_from_slice(b"\r\n\r\n");
    raw.extend_from_slice(body.as_bytes());
    stream.write_all(&raw).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

fn client(f: &fleet_rig::Fleet, address: SocketAddr) -> HttpClient {
    let file = f.dir.path().join("alice.token");
    std::fs::write(&file, token("alice")).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    HttpClient::connect(&config).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_repo_header_travels_over_http_and_comes_back_on_status_1023() {
    let f = fleet(&[("mars", size(4, 8))]);
    let address = f.serve().await;
    let c = client(&f, address);
    let made = c
        .submit_for_repo(&request("header-1023-1", 1), Some("spdrman/widgets"))
        .await
        .unwrap();
    let status = c.status(made.ticket_id).await.unwrap();
    assert_eq!(status.git_repo.as_deref(), Some("spdrman/widgets"));
    let plain = c.submit(&request("header-1023-2", 1)).await.unwrap();
    assert_eq!(c.status(plain.ticket_id).await.unwrap().git_repo, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_repo_headers_are_refused_before_anything_is_stored_1023() {
    let f = fleet(&[("mars", size(4, 8))]);
    let address = f.serve().await;
    let body = serde_json::to_string(&request("header-1023-bad", 1)).unwrap();
    let long = "a".repeat(101);
    for bad in [
        &b"a b"[..],
        b"\x1b[31mred",
        b"a/b/c",
        b"../etc",
        b"owner/.git",
        long.as_bytes(),
        "caf\u{e9}".as_bytes(),
        b"https://user:tok@host/o/r",
    ] {
        let reply = send(address, bad, &body).await;
        eprintln!(
            "{:?} -> {}",
            String::from_utf8_lossy(bad),
            reply.lines().next().unwrap_or("")
        );
        assert!(
            reply.starts_with("HTTP/1.1 400"),
            "{:?}: {reply}",
            String::from_utf8_lossy(bad)
        );
    }
    let good = send(address, b"spdrman/widgets", &body).await;
    assert!(good.starts_with("HTTP/1.1 200"), "{good}");
}
