use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{BusInfo, PassengerState, TicketId};
use busfactory_tui::depot::{spawn, Effect, Link, Update};

fn bus(n: u32) -> BusInfo {
    serde_json::from_value(serde_json::json!({
        "id": "mars-1",
        "hostname": "mars",
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 17_179_869_184u64},
        "reserved": null,
        "observed_at_ms": 1_000_000 + u64::from(n),
        "load": {"cpu_pct": n % 100, "io_pct": 0, "memory_pct": n % 90, "load1_x100": n * 7},
        "disk": {"budget": null, "reserved": 0, "free": 1_000_000_000u64 - u64::from(n) * 4096, "total": 2_000_000_000u64}
    }))
    .unwrap()
}

async fn fleet_of(passengers: usize) -> (Arc<FakeClient>, Vec<TicketId>) {
    let client = Arc::new(FakeClient::default());
    client.set_buses(vec![bus(0)]);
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
async fn a_look_reads_a_bounded_page_not_five_hundred_rows_1047() {
    let (client, ids) = fleet_of(300).await;
    for id in &ids {
        finished(&client, *id);
    }
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    let mut more = false;
    for _ in 0..5 {
        let Some(Update::Fleet(Ok(view))) = next_fleet(&mut link, Duration::from_secs(60)).await
        else {
            panic!("no look");
        };
        assert!(
            view.passengers.len() <= 100,
            "{} rows",
            view.passengers.len()
        );
        more = view.more;
        link.send(Effect::Refresh);
    }
    assert!(more, "the screen is told there are older passengers");
    let unfinished = PassengerState::ALL
        .iter()
        .filter(|s| !s.is_settled() || **s == PassengerState::OutcomeUnknown)
        .count() as u32;
    assert_eq!(client.calls("list"), 5 * (1 + unfinished));
    assert!(
        client.calls("rows") <= 500,
        "{} rows in 5 looks",
        client.calls("rows")
    );
}

#[tokio::test(start_paused = true)]
async fn every_look_asks_for_the_buses_so_a_banner_lags_by_one_pace_step_at_most_1047() {
    let (client, _) = fleet_of(3).await;
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    for _ in 0..5 {
        assert!(next_fleet(&mut link, Duration::from_secs(60))
            .await
            .is_some());
        link.send(Effect::Refresh);
    }
    assert_eq!(client.calls("list"), 5);
    assert_eq!(client.calls("buses"), 5);
}

#[tokio::test(start_paused = true)]
async fn a_bus_whose_load_and_free_space_move_every_look_does_not_keep_the_pace_up_1047() {
    let (client, _) = fleet_of(3).await;
    let churn = client.clone();
    tokio::spawn(async move {
        for n in 1.. {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            churn.set_buses(vec![bus(n)]);
        }
    });
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    let looks = passes_in(&mut link, Duration::from_secs(120)).await;
    assert!(
        (10..=20).contains(&looks),
        "{looks} looks in 2 minutes of load churn"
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

fn finished(client: &FakeClient, id: TicketId) {
    running(client, id);
    client
        .set_state(id, PassengerState::Collecting, None)
        .unwrap();
    client
        .set_state(id, PassengerState::Succeeded, None)
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_long_running_passenger_older_than_the_page_still_shows_1047() {
    let (client, ids) = fleet_of(151).await;
    running(&client, ids[0]);
    for id in &ids[1..] {
        finished(&client, *id);
    }
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    let Some(Update::Fleet(Ok(view))) = next_fleet(&mut link, Duration::from_secs(60)).await else {
        panic!("no look");
    };
    let unfinished: Vec<_> = view
        .passengers
        .iter()
        .filter(|p| !p.state.is_settled())
        .collect();
    assert_eq!(
        unfinished.len(),
        1,
        "the running passenger is on the screen"
    );
    assert_eq!(unfinished[0].id, ids[0]);
    assert!(view.more);
    assert!(
        client.calls("rows") <= 100 + 1,
        "{} rows in one look",
        client.calls("rows")
    );
}

#[tokio::test(start_paused = true)]
async fn a_fleet_inside_one_page_asks_for_one_list_per_look_1047() {
    let (client, _) = fleet_of(30).await;
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    assert!(next_fleet(&mut link, Duration::from_secs(60))
        .await
        .is_some());
    assert_eq!(client.calls("list"), 1);
}

#[tokio::test(start_paused = true)]
async fn hundreds_of_waiting_passengers_older_than_the_page_are_all_there_and_counted_1047() {
    let (client, ids) = fleet_of(500).await;
    running(&client, ids[0]);
    client
        .set_state(ids[0], PassengerState::OutcomeUnknown, None)
        .unwrap();
    for id in &ids[350..] {
        finished(&client, *id);
    }
    let mut link = spawn(client.clone(), Duration::from_secs(2));
    link.set_open(true);
    let Some(Update::Fleet(Ok(view))) = next_fleet(&mut link, Duration::from_secs(60)).await else {
        panic!("no look");
    };
    let waiting = view
        .passengers
        .iter()
        .filter(|p| p.state == PassengerState::Queued)
        .count();
    assert_eq!(waiting, 349, "the header counts every waiting passenger");
    assert!(
        view.passengers.iter().any(|p| p.id == ids[1]),
        "the oldest waiting one is there"
    );
    assert!(
        view.passengers.iter().any(|p| p.id == ids[0]),
        "an outcome unknown passenger older than the page is there"
    );
}
