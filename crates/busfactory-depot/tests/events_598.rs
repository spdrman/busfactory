#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot_core::PassengerState;
use reqwest::StatusCode;
use rig::{chunk, operator, request, rig, rig_with, Rig};

async fn within<T>(what: &str, seconds: u64, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(seconds), future)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen in {seconds}s"))
}

fn token(rig: &Rig) -> String {
    let path = rig
        .coordinator
        .config()
        .server
        .state_dir
        .join("client.token");
    std::fs::read_to_string(path).unwrap().trim().to_string()
}

async fn open(rig: &Rig, query: &str) -> reqwest::Response {
    rig.http
        .get(format!("{}/v1/events?{query}", rig.url))
        .bearer_auth(token(rig))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap()
}

async fn read_until(response: &mut reqwest::Response, seen: &mut String, needle: &str) {
    within(needle, 10, async {
        while !seen.contains(needle) {
            let part = response
                .chunk()
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("the stream ended before {needle:?}, got {seen:?}"));
            seen.push_str(&String::from_utf8_lossy(&part));
        }
    })
    .await;
}

#[tokio::test]
async fn j598_the_event_stream_needs_a_token_and_passengers_that_are_yours() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let without = rig
        .http
        .get(format!("{}/v1/events?passengers={}", rig.url, a.passenger))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    assert_eq!(without.status(), StatusCode::UNAUTHORIZED);
    let unknown = open(
        &rig,
        &format!("passengers={}", busfactory_depot_core::TicketId::new()),
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let empty = open(&rig, "passengers=").await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    let none = open(&rig, "").await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST);
    let many = vec![a.passenger.to_string(); 65].join(",");
    assert_eq!(
        open(&rig, &format!("passengers={many}")).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn j598_the_event_stream_tells_the_state_then_each_log_chunk_then_ends_when_the_passenger_has(
) {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let mut stream = open(&rig, &format!("passengers={}", a.passenger)).await;
    assert_eq!(stream.status(), StatusCode::OK);
    assert_eq!(
        stream.headers()["content-type"].to_str().unwrap(),
        "text/event-stream"
    );
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: state").await;
    read_until(&mut stream, &mut seen, "\"running\"").await;
    rig.logs(&a, &[chunk(1, "hello\n")]).await;
    read_until(&mut stream, &mut seen, "event: log").await;
    read_until(&mut stream, &mut seen, "hello").await;
    rig.logs(&a, &[chunk(2, "again\n")]).await;
    read_until(&mut stream, &mut seen, "again").await;
    let report = a.exited(&rig, 0);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert!(rig.state(a.passenger).is_settled());
    within("the end of the stream", 10, async {
        while let Some(part) = stream.chunk().await.unwrap() {
            seen.push_str(&String::from_utf8_lossy(&part));
        }
    })
    .await;
    assert!(seen.contains("event: end"), "{seen}");
}

#[tokio::test]
async fn j598_the_event_stream_skips_output_the_reader_already_has() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.logs(
        &a,
        &[chunk(1, "one\n"), chunk(2, "two\n"), chunk(3, "three\n")],
    )
    .await;
    let mut stream = open(&rig, &format!("passengers={}&since=2", a.passenger)).await;
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "three").await;
    assert!(
        !seen.contains("one\\n") && !seen.contains("two\\n"),
        "{seen}"
    );
}

#[tokio::test]
async fn j598_one_event_stream_follows_several_passengers() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let b = rig.start(request("b", &[])).await;
    let mut stream = open(&rig, &format!("passengers={},{}", a.passenger, b.passenger)).await;
    let mut seen = String::new();
    rig.logs(&a, &[chunk(1, "from-a\n")]).await;
    rig.logs(&b, &[chunk(1, "from-b\n")]).await;
    read_until(&mut stream, &mut seen, "from-a").await;
    read_until(&mut stream, &mut seen, "from-b").await;
    assert!(seen.contains(&a.passenger.to_string()) && seen.contains(&b.passenger.to_string()));
}

#[tokio::test]
async fn j598_a_fleet_without_runners_streams_the_engines_output_too() {
    let rig = rig_with(|config, _| config.server.bus_url = None).await;
    let passenger = rig
        .coordinator
        .submit(&operator(), &request("a", &[]))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    let mut stream = open(&rig, &format!("passengers={passenger}")).await;
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: state").await;
    let name = busfactory_depot_core::backend::service_name("local", passenger, 1);
    rig.backend.push_log(&name, "engine says hi\n");
    let ticks = async {
        loop {
            rig.tick().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::select! {
        () = ticks => unreachable!(),
        () = read_until(&mut stream, &mut seen, "engine says hi") => {}
    }
}

#[tokio::test]
async fn j598_a_change_wait_on_a_fleet_without_runners_sleeps_until_the_engine_has_output() {
    let rig = rig_with(|config, _| config.server.bus_url = None).await;
    let passenger = rig
        .coordinator
        .submit(&operator(), &request("a", &[]))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
    let coordinator = rig.coordinator.clone();
    let mut waiter = tokio::spawn(async move {
        coordinator
            .wait_change(&operator(), passenger, 20_000)
            .await
    });
    tokio::time::sleep(Duration::from_millis(1_600)).await;
    assert!(
        !waiter.is_finished(),
        "the wait woke by itself on a quiet fleet"
    );
    let name = busfactory_depot_core::backend::service_name("local", passenger, 1);
    rig.backend.push_log(&name, "something\n");
    rig.tick().await;
    let woke = within("the wait", 5, &mut waiter).await.unwrap().unwrap();
    assert!(!woke.terminal);
}
