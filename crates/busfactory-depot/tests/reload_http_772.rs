#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;
use std::path::Path;

use busfactory_depot::cli;
use busfactory_depot::client::HttpClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::ErrorCode;
use fleet_rig::{fleet, token, Fleet};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn serve_config(fleet: &Fleet, body: &str) -> std::path::PathBuf {
    let state = fleet.coordinator.config().server.state_dir.clone();
    let path = fleet.dir.path().join("served.toml");
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\n{body}")).unwrap();
    fleet.coordinator.set_config_path(Some(path.clone()));
    path
}

fn client_config(fleet: &Fleet, address: SocketAddr, who: &str) -> std::path::PathBuf {
    let tokens = fleet.dir.path().join(format!("{who}.token"));
    std::fs::write(&tokens, token(who)).unwrap();
    let path = fleet.dir.path().join(format!("{who}.toml"));
    std::fs::write(
        &path,
        format!("[client]\nurl = \"http://{address}\"\ntoken_file = {tokens:?}\n"),
    )
    .unwrap();
    path
}

fn client(path: &Path) -> HttpClient {
    HttpClient::connect(&DepotConfig::load(Some(path)).unwrap()).unwrap()
}

async fn post_reload(address: SocketAddr, who: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST /v1/reload HTTP/1.1\r\nHost: fleet\r\ndepot-protocol: 3\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        token(who)
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reload_command_reaches_the_coordinator_over_http_with_no_docker_on_the_path_772() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    assert_eq!(fleet.coordinator.config().limits.retention_days, 7);
    serve_config(&fleet, "[limits]\nretention_days = 9\n");
    let config = client_config(&fleet, address, "op");
    let no_docker = tempfile::tempdir().unwrap();
    let path = std::env::var_os("PATH");
    std::env::set_var("PATH", no_docker.path());
    let code = tokio::task::spawn_blocking(move || {
        cli::run(cli::parse([
            "--config".into(),
            config.into_os_string(),
            "reload".into(),
        ]))
    })
    .await
    .unwrap();
    std::env::set_var("PATH", path.unwrap_or_default());
    assert_eq!(code, 0);
    assert_eq!(fleet.coordinator.config().limits.retention_days, 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_operator_token_reloads_over_http_and_gets_what_changed_772() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    serve_config(&fleet, "[limits]\nretention_days = 9\n");
    let reply = post_reload(address, "op").await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.contains("limits.retention_days"), "{reply}");
    let changes = client(&client_config(&fleet, address, "op"))
        .reload()
        .await
        .unwrap();
    assert!(changes.changed.is_empty(), "{changes:?}");
    assert_eq!(fleet.coordinator.config().limits.retention_days, 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_config_comes_back_as_an_error_with_its_reason_772() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let path = serve_config(&fleet, "[limits\nretention_days = 9\n");
    let error = client(&client_config(&fleet, address, "op"))
        .reload()
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidConfig);
    assert!(
        error.message.contains(path.to_str().unwrap()),
        "{}",
        error.message
    );
    assert_eq!(fleet.coordinator.config().limits.retention_days, 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_that_is_not_an_operator_is_refused_and_nothing_reloads_772() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    serve_config(&fleet, "[limits]\nretention_days = 9\n");
    assert!(post_reload(address, "alice")
        .await
        .starts_with("HTTP/1.1 403"));
    let error = client(&client_config(&fleet, address, "alice"))
        .reload()
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PermissionDenied);
    assert_eq!(fleet.coordinator.config().limits.retention_days, 7);
}
