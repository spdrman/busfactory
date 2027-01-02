use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{BusInfo, PassengerState, TicketId};
use busfactory_tui::depot::{spawn, Effect, Link, Update};

async fn fleet_of(passengers: usize) -> (Arc<FakeClient>, Vec<TicketId>) {
    let client = Arc::new(FakeClient::default());
    let bus: BusInfo = serde_json::from_value(serde_json::json!({
        "id": "mars-1",
        "hostname": "mars",
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 17_179_869_184u64},
        "reserved": null,
        "observed_at_ms": 1_000_000
    }))
    .unwrap();
    client.set_buses(vec![bus]);
    let mut ids = Vec::new();
    for n in 0..passengers {
        let request = DepotConfig::default()
            .request(PassengerSpec {
                argv: vec!["cargo".into(), "test".into()],
                profile: Some("unit-test".into()),
                idempotency_key: Some(format!("k{n}")),
                ..PassengerSpec::default()
            })
            .unwrap();
        ids.push(client.submit(&request).await.unwrap().ticket_id);
    }
    (client, ids)
}

fn running(client: &FakeClient, id: TicketId) {
    client
        .set_state(id, PassengerState::Submitted, None)
        .unwrap();
    client.set_state(id, PassengerState::Running, None).unwrap();
}

async fn next_fleet(link: &mut Link, within: Duration) -> Option<Update> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, link.updates.recv()).await {
            Ok(Some(update @ Update::Fleet(_))) => return Some(update),
            Ok(Some(_)) => continue,
            _ => return None,
        }
    }
}

async fn passes_in(link: &mut Link, span: Duration) -> u32 {
    let end = tokio::time::Instant::now() + span;
    let mut passes = 0;
    while tokio::time::Instant::now() < end {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Some(Update::Fleet(_))) = tokio::time::timeout(left, link.updates.recv()).await {
            passes += 1;
        }
    }
    passes
}

#[tokio::test(start_paused = true)]
async fn a_refresh_is_one_list_request_and_the_buses_come_from_the_page_1047() {
    let (client, _) = fleet_of(3).await;
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    for _ in 0..5 {
        assert!(next_fleet(&mut link, Duration::from_secs(60))
            .await
            .is_some());
        link.send(Effect::Refresh);
    }
    assert_eq!(client.calls("list"), 5, "one bounded request per pass");
    assert_eq!(
        client.calls("buses"),
        1,
        "the bus list is asked for once in five passes, the page carries the rest"
    );
}

#[tokio::test(start_paused = true)]
async fn a_quiet_fleet_is_asked_less_often_and_a_change_brings_the_pace_back_1047() {
    let (client, ids) = fleet_of(3).await;
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    let quiet = passes_in(&mut link, Duration::from_secs(120)).await;
    assert!(
        (10..=20).contains(&quiet),
        "{quiet} passes in 2 minutes of nothing"
    );

    running(&client, ids[0]);
    let Some(Update::Fleet(Ok(view))) = next_fleet(&mut link, Duration::from_secs(9)).await else {
        panic!("the change did not show within the slowest pace");
    };
    let seen = view.passengers.iter().find(|p| p.id == ids[0]).unwrap();
    assert_eq!(seen.state, PassengerState::Running);
    assert!(
        next_fleet(&mut link, Duration::from_secs(3))
            .await
            .is_some(),
        "after a change the next look is back at the base pace"
    );
}

#[tokio::test(start_paused = true)]
async fn the_parcels_of_a_watched_passenger_are_read_once_per_state_not_every_pass_1047() {
    let (client, ids) = fleet_of(1).await;
    running(&client, ids[0]);
    client.add_parcel(ids[0], "out.txt", b"hello").unwrap();
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    link.send(Effect::Watch(Some((ids[0], 1))));
    passes_in(&mut link, Duration::from_secs(60)).await;
    assert_eq!(client.calls("parcels"), 1);

    client
        .set_state(ids[0], PassengerState::Collecting, None)
        .unwrap();
    passes_in(&mut link, Duration::from_secs(30)).await;
    assert_eq!(client.calls("parcels"), 2, "a new state reads them again");
}
