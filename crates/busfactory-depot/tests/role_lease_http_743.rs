#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;

use busfactory_depot::client::HttpClient;
use busfactory_depot::role_lease::RoleLeaseChange;
use busfactory_depot_core::config::{DepotConfig, Role};
use fleet_rig::{fleet, token};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn send(address: SocketAddr, path: &str, who: &str, body: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: fleet\r\ndepot-protocol: 3\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        token(who),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leasing_a_role_is_for_operators_only_743() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let body = r#"{"role":"bus","why":"benchmark turn","for_seconds":60}"#;
    assert!(send(address, "/v1/buses/MARS/role-lease", "alice", body)
        .await
        .starts_with("HTTP/1.1 403"));
    assert!(send(address, "/v1/buses/MARS/role-lease", "op", body)
        .await
        .starts_with("HTTP/1.1 200"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lease_asked_for_by_the_client_shows_in_the_roster_743() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let file = fleet.dir.path().join("op.token");
    std::fs::write(&file, token("op")).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    let op = HttpClient::connect(&config).unwrap();
    op.lease_role(
        "HIGARA",
        &RoleLeaseChange {
            role: Role::Bus,
            why: "benchmark turn".into(),
            for_seconds: 60,
        },
    )
    .await
    .unwrap();
    let members = op.roster().await.unwrap();
    assert_eq!(
        members
            .iter()
            .find(|m| m.hostname == "HIGARA")
            .unwrap()
            .role,
        Some(Role::Bus)
    );
}
