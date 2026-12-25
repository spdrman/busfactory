#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::Image;
use busfactory_depot_core::{Arch, DepotError, ErrorCode, PassengerRequest, Platform};
use rig::{operator, request, rig_with, Rig, GIB};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn any(key: &str) -> PassengerRequest {
    let mut wanted = serde_json::to_value(request(key, &[])).unwrap();
    wanted["alternatives"] = serde_json::json!([
        {"image": "rust", "platform": {"arch": "amd64"}},
        {"image": "rust-arm64", "platform": {"arch": "arm64"}},
    ]);
    serde_json::from_value(wanted).unwrap()
}

async fn both_images() -> Rig {
    rig_with(|config, _| {
        config.fleet.max_memory_overcommit = 8.0;
        let mut arm: Image = config.images["rust"].clone();
        arm.platform = Platform { arch: Arch::Arm64 };
        config.images.insert("rust-arm64".into(), arm);
    })
    .await
}

fn older_answer(body: &[u8]) -> String {
    let unknown = String::from_utf8(body.to_vec())
        .unwrap()
        .replace("\"alternatives\"", "\"alternativez\"");
    let refused = serde_json::from_str::<PassengerRequest>(&unknown).unwrap_err();
    let message = format!("request body: {refused}").replace("alternativez", "alternatives");
    serde_json::to_string(&DepotError::new(ErrorCode::InvalidArgument, message)).unwrap()
}

async fn older_coordinator() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut seen = Vec::new();
        let body = loop {
            let mut part = [0u8; 4096];
            let read = socket.read(&mut part).await.unwrap();
            assert_ne!(read, 0, "the request broke off");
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
        let answer = older_answer(&body);
        let reply = format!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    });
    url
}

#[tokio::test]
async fn an_older_coordinator_is_named_as_the_reason_and_the_way_out_742() {
    let mut rig = both_images().await;
    rig.url = older_coordinator().await;
    let refused = rig.client().submit(&any("new-client")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(refused.message.contains("older"), "{}", refused.message);
    assert!(
        refused.message.contains("--platform amd64"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_current_coordinator_that_refuses_the_pair_is_not_called_old_742() {
    let rig = both_images().await;
    let mut wanted = any("one-arm");
    wanted.alternatives.pop();
    let refused = rig.client().submit(&wanted).await.unwrap_err();
    assert!(!refused.message.contains("older"), "{}", refused.message);
    assert!(
        refused.message.contains("two or more"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_back_off_on_one_image_takes_the_reserve_off_a_passenger_that_may_run_on_it_742() {
    let rig = both_images().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let sized = |mut wanted: PassengerRequest| {
        wanted.class = Some("test".into());
        wanted.resources.memory_bytes = 8 * GIB;
        wanted.reserve_memory_bytes = Some(GIB);
        wanted
    };
    let a = rig.start(sized(request("killed", &[]))).await;
    let mut report = a.exited(&rig, 137);
    report.oom_killed = true;
    report.peak_memory_bytes = Some(8 * GIB);
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
    let mut wanted = sized(any("next"));
    wanted.image = "rust-arm64".into();
    wanted.platform = Platform { arch: Arch::Arm64 };
    let passenger = rig
        .coordinator
        .submit(&operator(), &wanted)
        .unwrap()
        .ticket_id;
    assert_eq!(rig.status(passenger).request.reserve_memory_bytes, None);
}
