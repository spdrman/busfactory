#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::net::SocketAddr;

use busfactory_depot::client::HttpClient;
use busfactory_depot::roster::{NodeChange, RoleChange, Standing};
use busfactory_depot_core::config::{DepotConfig, Role};
use pool_rig::{pool, token};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn send(address: SocketAddr, method: &str, path: &str, who: &str, body: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: pool\r\ndepot-protocol: 3\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        token(who),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

fn client(pool: &pool_rig::Pool, address: SocketAddr, who: &str) -> HttpClient {
    let file = pool.dir.path().join(format!("{who}.token"));
    std::fs::write(&file, token(who)).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    HttpClient::connect(&config).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_a_node_is_for_operators_only_669() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let body = r#"{"standing":"maintenance","why":"disk swap"}"#;
    assert!(send(address, "POST", "/v1/nodes/MARS", "alice", body).await.starts_with("HTTP/1.1 403"));
    assert!(send(address, "POST", "/v1/nodes/MARS", "op", body).await.starts_with("HTTP/1.1 200"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_change_by_the_client_shows_in_the_roster_read_back_669() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let op = client(&pool, address, "op");
    op.set_node("HIGARA", &NodeChange { standing: Standing::Out, why: "retired".into() }).await.unwrap();
    let members = op.roster().await.unwrap();
    let higara = members.iter().find(|m| m.hostname == "HIGARA").unwrap();
    assert_eq!((higara.standing, higara.why.as_str(), higara.actor.as_str()), (Standing::Out, "retired", "op"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setting_a_role_is_for_operators_only_669() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let body = r#"{"role":"control","why":"registry"}"#;
    assert!(send(address, "POST", "/v1/nodes/MARS/role", "alice", body).await.starts_with("HTTP/1.1 403"));
    assert!(send(address, "POST", "/v1/nodes/MARS/role", "op", body).await.starts_with("HTTP/1.1 200"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_set_by_the_client_shows_in_the_roster_read_back_669() {
    let pool = pool(&[]);
    let address = pool.serve().await;
    let op = client(&pool, address, "op");
    op.set_role("HIGARA", &RoleChange { role: Role::Control, why: "registry".into() }).await.unwrap();
    let members = op.roster().await.unwrap();
    let higara = members.iter().find(|m| m.hostname == "HIGARA").unwrap();
    assert_eq!((higara.role, higara.standing, higara.why.as_str(), higara.actor.as_str()), (Some(Role::Control), Standing::Out, "registry", "op"));
    let body = serde_json::to_value(&members).unwrap();
    assert_eq!(body[0]["role"], "control");
}
