#[path = "common/runner_rig.rs"]
mod rig;

use std::path::Path;
use std::sync::Mutex;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerRequest, TicketId};
use clap::Parser;
use rig::{operator, request, rig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SENTENCE: &str = "this fleet's coordinator is older than this client and has no groups; drop --group (and unset DEPOT_GROUP) or update the coordinator";

static ENV: Mutex<()> = Mutex::new(());

struct Cli {
    source: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn cli() -> Cli {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    Cli {
        source,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn submit(cli: &Cli, env_group: Option<&str>, flags: &[&str]) -> u8 {
    let _held = ENV.lock().unwrap_or_else(|e| e.into_inner());
    match env_group {
        Some(value) => std::env::set_var("DEPOT_GROUP", value),
        None => std::env::remove_var("DEPOT_GROUP"),
    }
    let workspace = cli.source.path().display().to_string();
    let parsed = DepotCli::try_parse_from(
        [
            "depot",
            "submit",
            "--image",
            "rust",
            "--cpu",
            "1",
            "--memory",
            "1GiB",
            "--workspace",
        ]
        .into_iter()
        .chain([workspace.as_str()])
        .chain(flags.iter().copied())
        .chain(["--", "bash", "-c", "true"]),
    );
    let parsed = parsed.unwrap_or_else(|e| panic!("{e}"));
    let action: Action = parsed.action.unwrap();
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let run = run_with(
                action,
                &cli.config,
                &cli.fake,
                false,
                Path::new(cli.sessions.path()),
            );
            tokio::time::timeout(std::time::Duration::from_secs(20), run)
                .await
                .unwrap_or(250)
        });
    std::env::remove_var("DEPOT_GROUP");
    code
}

fn requests(cli: &Cli) -> Vec<serde_json::Value> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(cli.fake.list(&ListQuery::default()))
        .unwrap()
        .passengers
        .into_iter()
        .rev()
        .map(|j| serde_json::to_value(j.request).unwrap())
        .collect()
}

fn grouped(key: &str, group: Option<&str>) -> PassengerRequest {
    let mut wanted = serde_json::to_value(request(key, &[])).unwrap();
    if let Some(group) = group {
        wanted["group"] = serde_json::json!(group);
    }
    serde_json::from_value(wanted).unwrap()
}

#[test]
fn group_reaches_the_request_995() {
    let cli = cli();
    assert_eq!(submit(&cli, None, &["--group", "agent-a"]), 0);
    assert_eq!(requests(&cli)[0]["group"], "agent-a");
}

#[test]
fn the_environment_names_the_group_when_there_is_no_flag_and_the_flag_wins_995() {
    let cli = cli();
    assert_eq!(submit(&cli, Some("from-env"), &[]), 0);
    assert_eq!(submit(&cli, Some("from-env"), &["--group", "from-flag"]), 0);
    let sent = requests(&cli);
    assert_eq!(sent[0]["group"], "from-env");
    assert_eq!(sent[1]["group"], "from-flag");
}

#[test]
fn with_neither_the_body_has_the_keys_it_has_today_995() {
    let cli = cli();
    assert_eq!(submit(&cli, None, &["--group", "agent-a"]), 0);
    assert_eq!(submit(&cli, None, &[]), 0);
    let sent = requests(&cli);
    assert!(sent[0].get("group").is_some());
    let mut keys: Vec<&str> = sent[1]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let rc1_keys: Vec<&str> = sent[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .filter(|k| *k != "group")
        .collect();
    let mut rc1_keys = rc1_keys;
    rc1_keys.sort_unstable();
    assert_eq!(keys, rc1_keys);
}

#[test]
fn a_group_that_is_not_a_plain_name_is_refused_before_sending_995() {
    let cli = cli();
    assert_eq!(submit(&cli, None, &["--group", "agent-a"]), 0);
    assert_ne!(submit(&cli, None, &["--group", "Not A Name"]), 0);
    assert_ne!(submit(&cli, None, &["--group", &"a".repeat(65)]), 0);
    assert_eq!(requests(&cli).len(), 1);
}

#[tokio::test]
async fn an_unknown_field_group_becomes_the_older_coordinator_sentence_995() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let body = loop {
                let mut part = [0u8; 4096];
                let read = socket.read(&mut part).await.unwrap();
                if read == 0 {
                    break Vec::new();
                }
                seen.extend_from_slice(&part[..read]);
                let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&seen[..end]).to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                if seen.len() >= end + 4 + length {
                    break seen[end + 4..].to_vec();
                }
            };
            let body = String::from_utf8(body).unwrap();
            let (status, answer) = if body.contains("\"group\"") {
                (
                    "400 Bad Request",
                    serde_json::to_string(&DepotError::new(
                        ErrorCode::InvalidArgument,
                        "request body: unknown field `group`, expected one of `argv`, `cwd` at line 1 column 700",
                    ))
                    .unwrap(),
                )
            } else {
                (
                    "200 OK",
                    serde_json::json!({
                        "ticket_id": TicketId::new().to_string(),
                        "trip_id": TicketId::new().to_string(),
                        "state": "queued",
                        "luggage": null,
                        "deduplicated": false
                    })
                    .to_string(),
                )
            };
            let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let mut rig = rig().await;
    rig.url = url;
    let client = rig.client();
    let refused = DepotClient::submit(&client, &grouped("k", Some("agent-a")))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert_eq!(refused.message, SENTENCE);
    assert!(DepotClient::submit(&client, &grouped("k2", None))
        .await
        .is_ok());
}

#[tokio::test]
async fn the_same_key_with_another_group_is_still_the_same_passenger_995() {
    let rig = rig().await;
    let first = rig
        .coordinator
        .submit(&operator(), &grouped("same", Some("agent-a")))
        .unwrap();
    let again = rig
        .coordinator
        .submit(&operator(), &grouped("same", Some("agent-b")))
        .unwrap();
    assert_eq!(first.ticket_id, again.ticket_id);
    assert!(again.deduplicated);
    let status = serde_json::to_value(rig.status(first.ticket_id)).unwrap();
    assert_eq!(status["group"], "agent-a");
}

#[tokio::test]
async fn the_group_is_in_the_column_and_the_status_and_not_in_the_stored_request_995() {
    let rig = rig().await;
    let sent = rig
        .coordinator
        .submit(&operator(), &grouped("stored", Some("agent-a")))
        .unwrap();
    let status = serde_json::to_value(rig.status(sent.ticket_id)).unwrap();
    assert_eq!(status["group"], "agent-a");
    assert!(status["request"].get("group").is_none());
    let db = rusqlite::Connection::open(
        rig.coordinator
            .config()
            .server
            .state_dir
            .join("journal.sqlite"),
    )
    .unwrap();
    let (column, stored): (Option<String>, String) = db
        .query_row(
            "SELECT submit_group, request FROM passengers WHERE id = ?1",
            [sent.ticket_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(column.as_deref(), Some("agent-a"));
    assert!(!stored.contains("group"));
}

#[tokio::test]
async fn two_groups_with_three_and_two_unfinished_passengers_give_groups_active_two_995() {
    let rig = rig().await;
    for (n, group) in ["agent-a", "agent-a", "agent-a", "agent-b", "agent-b"]
        .into_iter()
        .enumerate()
    {
        rig.coordinator
            .submit(&operator(), &grouped(&format!("k{n}"), Some(group)))
            .unwrap();
    }
    rig.coordinator.buses().await;
    rig.coordinator.sample().unwrap();
    let load = rig.coordinator.queue().await.unwrap().load.unwrap();
    assert!(load
        .render()
        .contains("groups active 2: agent-a 3 queued 0 running, agent-b 2 queued 0 running"));
    let load = serde_json::to_value(load).unwrap();
    assert_eq!(load["groups_active"], 2);
    assert_eq!(load["groups"]["agent-a"]["queued"], 3);
    assert_eq!(load["groups"]["agent-b"]["queued"], 2);
    assert_eq!(load["groups"]["agent-a"]["running"], 0);
}

#[tokio::test]
async fn a_passenger_with_no_group_is_counted_under_its_principal_995() {
    let rig = rig().await;
    rig.coordinator
        .submit(&operator(), &grouped("plain", None))
        .unwrap();
    rig.coordinator.buses().await;
    rig.coordinator.sample().unwrap();
    let load = rig.coordinator.queue().await.unwrap().load.unwrap();
    let load = serde_json::to_value(load).unwrap();
    assert_eq!(load["groups_active"], 1);
    assert_eq!(load["groups"]["@local"]["queued"], 1);
}

#[tokio::test]
async fn a_queue_with_no_passengers_has_no_group_keys_995() {
    let rig = rig().await;
    rig.coordinator.buses().await;
    rig.coordinator.sample().unwrap();
    let load = rig.coordinator.queue().await.unwrap().load.unwrap();
    let load = serde_json::to_value(load).unwrap();
    assert!(load.get("groups_active").is_none());
    assert!(load.get("groups").is_none());
}

#[tokio::test]
async fn a_group_named_like_the_principal_is_not_the_principal_s_own_count_995() {
    let rig = rig().await;
    rig.coordinator
        .submit(&operator(), &grouped("plain", None))
        .unwrap();
    rig.coordinator
        .submit(&operator(), &grouped("named", Some("local")))
        .unwrap();
    rig.coordinator.buses().await;
    rig.coordinator.sample().unwrap();
    let load = rig.coordinator.queue().await.unwrap().load.unwrap();
    let load = serde_json::to_value(load).unwrap();
    assert_eq!(load["groups_active"], 2);
    assert_eq!(load["groups"]["local"]["queued"], 1);
    assert_eq!(load["groups"]["@local"]["queued"], 1);
}

#[tokio::test]
async fn the_group_counts_are_the_ticks_and_status_and_queue_show_the_same_load_995() {
    let rig = rig().await;
    rig.coordinator.buses().await;
    rig.coordinator.sample().unwrap();
    for (n, group) in ["agent-a", "agent-b", "agent-b"].into_iter().enumerate() {
        rig.coordinator
            .submit(&operator(), &grouped(&format!("late{n}"), Some(group)))
            .unwrap();
    }
    let queue = rig.coordinator.queue().await.unwrap().load.unwrap();
    let status = rig.coordinator.fleet_status().await.load.unwrap();
    assert_eq!(status, queue);
    assert_eq!(queue.queued, 0);
    assert!(queue.groups.is_empty());
    rig.clock.advance(60_000);
    rig.coordinator.sample().unwrap();
    let queue = rig.coordinator.queue().await.unwrap().load.unwrap();
    let status = rig.coordinator.fleet_status().await.load.unwrap();
    assert_eq!(status, queue);
    assert_eq!(queue.queued, 3);
    assert_eq!(queue.groups_active, 2);
    assert_eq!(queue.groups["agent-b"].queued, 2);
}

#[tokio::test]
async fn a_started_passenger_counts_as_running_and_the_rest_as_queued_995() {
    let rig = rig().await;
    let sent = rig
        .coordinator
        .submit(&operator(), &grouped("go", Some("agent-a")))
        .unwrap();
    rig.tick().await;
    rig.tick().await;
    assert_eq!(
        rig.state(sent.ticket_id),
        busfactory_depot_core::PassengerState::Running
    );
    rig.clock.advance(60_000);
    rig.coordinator.sample().unwrap();
    let load = rig.coordinator.queue().await.unwrap().load.unwrap();
    assert_eq!(load.groups["agent-a"].running, 1);
    assert_eq!(load.groups["agent-a"].queued, 0);
    assert_eq!(load.running, 1);
}
