#[path = "common/runner_rig.rs"]
mod rig;

use std::sync::{Arc, Mutex};

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::fallback::submit_portable;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerRequest, TicketId};
use rig::{request, rig_with};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn portable(key: &str) -> PassengerRequest {
    let mut wanted = serde_json::to_value(request(key, &[])).unwrap();
    wanted["alternatives"] = serde_json::json!([
        {"image": "rust", "platform": {"arch": "amd64"}},
        {"image": "rust-arm64", "platform": {"arch": "arm64"}},
    ]);
    serde_json::from_value(wanted).unwrap()
}

#[tokio::test]
async fn the_real_client_and_the_fallback_agree_on_the_older_coordinator_sentence_805() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = bodies.clone();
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
            let old = body.contains("\"alternatives\"");
            sink.lock().unwrap().push(body);
            let (status, answer) = if old {
                (
                    "400 Bad Request",
                    serde_json::to_string(&DepotError::new(
                        ErrorCode::InvalidArgument,
                        "request body: unknown field `alternatives`, expected one of `argv`, `cwd` at line 1 column 700",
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
    let mut rig = rig_with(|_, _| {}).await;
    rig.url = url;
    let client = rig.client();
    let (_, note) = submit_portable(&client as &dyn DepotClient, &portable("k"), true, None)
        .await
        .unwrap();
    assert!(note.is_some());
    let sent = bodies.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("alternatives") && !sent[1].contains("alternatives"));
    assert!(
        submit_portable(&client as &dyn DepotClient, &portable("k2"), false, None)
            .await
            .is_err()
    );
    assert_eq!(bodies.lock().unwrap().len(), 3);
}
