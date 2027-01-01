#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerRequest, TicketId};
use rig::{request, rig_with};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SENTENCE: &str = "this fleet's coordinator is older than this client and has no named queues; drop --queue or update the coordinator";

fn queued(key: &str, queue: Option<&str>) -> PassengerRequest {
    let mut wanted = serde_json::to_value(request(key, &[])).unwrap();
    if let Some(queue) = queue {
        wanted["queue"] = serde_json::json!(queue);
    }
    serde_json::from_value(wanted).unwrap()
}

#[tokio::test]
async fn an_unknown_field_queue_becomes_the_older_coordinator_sentence_964() {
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
            let (status, answer) = if body.contains("\"queue\"") {
                (
                    "400 Bad Request",
                    serde_json::to_string(&DepotError::new(
                        ErrorCode::InvalidArgument,
                        "request body: unknown field `queue`, expected one of `argv`, `cwd` at line 1 column 700",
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
    let refused = DepotClient::submit(&client, &queued("k", Some("bench")))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert_eq!(refused.message, SENTENCE);
    assert!(DepotClient::submit(&client, &queued("k2", None))
        .await
        .is_ok());
}
