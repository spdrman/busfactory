use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::connect::Check;
use busfactory_depot::executor::ClientCheck;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::bus::{Arch, Availability, BusInfo, Platform};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::ImageAlias;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::state::PassengerState;
use busfactory_depot_core::ResourceRequest;

const CONFIG: &str = r#"
[client]
url = "https://127.0.0.1:1"
token_file = "/nonexistent/token"

"#;

fn bus(id: &str, host: &str, arch: Arch, eligible: bool, availability: Availability) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: host.into(),
        platform: Platform { arch },
        eligible,
        availability,
        total: ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
        },
        ineligible_reasons: Vec::new(),
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

fn images() -> std::collections::BTreeMap<String, ImageAlias> {
    std::collections::BTreeMap::from([(
        "lab-arm64".to_owned(),
        ImageAlias {
            arch: Arch::Arm64,
            build_on: Arch::Arm64,
            dockerfile: "Dockerfile".into(),
        },
    )])
}

fn check(dir: &tempfile::TempDir, fake: Arc<FakeClient>) -> ClientCheck {
    let path = dir.path().join("depot.toml");
    std::fs::write(&path, CONFIG).unwrap();
    ClientCheck {
        config: path,
        images: images(),
        connect: Box::new(move |_| Ok(fake.clone() as Arc<dyn DepotClient>)),
    }
}

fn fake() -> Arc<FakeClient> {
    let fleet = format!("{CONFIG}\n[images.lab-arm64]\nreference = \"10.0.0.1:5000/depot/lab-arm64@sha256:{}\"\nplatform = {{ arch = \"arm64\" }}\n", "0".repeat(64));
    let fake = Arc::new(FakeClient::new(DepotConfig::parse(&fleet).unwrap()));
    fake.set_buses(vec![
        bus("w1", "bus-a", Arch::Arm64, true, Availability::Ready),
        bus("w2", "bus-b", Arch::Arm64, true, Availability::Ready),
        bus("w3", "bus-c", Arch::Amd64, false, Availability::Ready),
        bus("w4", "bus-d", Arch::Arm64, true, Availability::Draining),
    ]);
    fake
}

#[tokio::test]
async fn the_buses_it_offers_are_the_ready_eligible_ones_with_their_architecture() {
    let dir = tempfile::tempdir().unwrap();
    let got = check(&dir, fake()).buses().await.unwrap();
    assert_eq!(
        got,
        [
            ("bus-a".to_owned(), Arch::Arm64),
            ("bus-b".to_owned(), Arch::Arm64)
        ]
    );
}

#[tokio::test]
async fn a_throw_away_passenger_is_submitted_on_the_approved_image_and_the_answer_is_the_bus_it_ran_on(
) {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let runner = fake.clone();
    let finisher = tokio::spawn(async move {
        loop {
            let page = runner.list(&ListQuery::default()).await.unwrap();
            if let Some(passenger) = page.passengers.first() {
                let id = passenger.id;
                runner.set_bus(id, "w2").unwrap();
                for next in [
                    PassengerState::Submitted,
                    PassengerState::Starting,
                    PassengerState::Running,
                    PassengerState::Collecting,
                    PassengerState::Succeeded,
                ] {
                    runner.set_state(id, next, None).unwrap();
                }
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let bus = check(&dir, fake.clone())
        .probe(Arch::Arm64, "connect-test-1")
        .await
        .unwrap();
    assert_eq!(bus, "bus-b");
    let id = finisher.await.unwrap();
    let sent = fake.status(id).await.unwrap().request;
    assert_eq!(sent.image, "lab-arm64");
    assert_eq!(sent.platform.arch, Arch::Arm64);
    assert_eq!(sent.idempotency_key, "connect-test-1");
    assert!(sent.luggage.is_none());
}

#[tokio::test]
async fn an_architecture_with_no_approved_image_is_said_in_words_and_nothing_is_submitted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let why = check(&dir, fake.clone())
        .probe(Arch::Amd64, "k")
        .await
        .unwrap_err();
    assert!(why.contains("amd64"), "{why}");
    assert!(fake
        .list(&ListQuery::default())
        .await
        .unwrap()
        .passengers
        .is_empty());
}

#[tokio::test]
async fn a_passenger_that_does_not_succeed_is_an_error_naming_how_it_ended() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let runner = fake.clone();
    tokio::spawn(async move {
        loop {
            let page = runner.list(&ListQuery::default()).await.unwrap();
            if let Some(passenger) = page.passengers.first() {
                runner.cancel(passenger.id).await.unwrap();
                runner
                    .set_state(passenger.id, PassengerState::Cancelled, None)
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let why = check(&dir, fake).probe(Arch::Arm64, "k").await.unwrap_err();
    assert!(why.contains("cancelled"), "{why}");
}

#[tokio::test]
async fn a_fleet_the_client_cannot_reach_fails_doctor_and_says_which_check() {
    let dir = tempfile::tempdir().unwrap();
    let why = check(&dir, fake()).doctor().await.unwrap_err();
    assert!(!why.is_empty());
}

#[tokio::test]
async fn a_coordinator_that_cannot_be_connected_to_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("depot.toml");
    std::fs::write(&path, CONFIG).unwrap();
    let broken = ClientCheck {
        config: path,
        images: images(),
        connect: Box::new(|_| {
            Err(busfactory_depot_core::DepotError::new(
                busfactory_depot_core::ErrorCode::ManagerUnavailable,
                "no route",
            ))
        }),
    };
    assert!(broken.buses().await.unwrap_err().contains("no route"));
}

#[tokio::test]
async fn passengers_that_together_fill_the_fleet_reach_every_bus_of_the_architecture() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    fake.set_buses(vec![
        bus("w1", "bus-a", Arch::Arm64, true, Availability::Ready),
        bus("w2", "bus-b", Arch::Arm64, true, Availability::Ready),
    ]);
    let runner = fake.clone();
    let finisher = tokio::spawn(async move {
        let mut done = 0u64;
        loop {
            let page = runner.list(&ListQuery::default()).await.unwrap();
            if page.passengers.len() >= 8 {
                for (n, passenger) in page.passengers.iter().enumerate() {
                    runner
                        .set_bus(passenger.id, if n % 2 == 0 { "w1" } else { "w2" })
                        .unwrap();
                    for next in [
                        PassengerState::Submitted,
                        PassengerState::Starting,
                        PassengerState::Running,
                        PassengerState::Collecting,
                        PassengerState::Succeeded,
                    ] {
                        runner.set_state(passenger.id, next, None).unwrap();
                    }
                    done += 1;
                }
                return done;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let buses = ["bus-a".to_owned(), "bus-b".to_owned()];
    let (seen, why) = check(&dir, fake.clone())
        .spread(Arch::Arm64, &buses, "spread")
        .await;
    assert_eq!(why, "");
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), buses);
    assert_eq!(finisher.await.unwrap(), 8);
    let sent: Vec<_> = fake.list(&ListQuery::default()).await.unwrap().passengers;
    assert!(sent.iter().all(
        |j| j.request.argv == ["sleep", "15"] && j.request.resources.nano_cpus == 1_000_000_000
    ));
    assert!(sent
        .iter()
        .all(|j| j.request.idempotency_key.starts_with("spread-")));
}

#[tokio::test]
async fn a_fleet_with_no_room_beside_its_guards_says_so_and_submits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let fake = fake();
    let mut tight = bus("w1", "bus-a", Arch::Arm64, true, Availability::Ready);
    tight.total.nano_cpus = 1_000_000_000;
    tight.reserved = Some(ResourceRequest {
        nano_cpus: 950_000_000,
        memory_bytes: 0,
    });
    fake.set_buses(vec![tight]);
    let (seen, why) = check(&dir, fake.clone())
        .spread(Arch::Arm64, &["bus-a".to_owned()], "k")
        .await;
    assert!(seen.is_empty());
    assert!(why.contains("0.1 CPU"), "{why}");
    assert!(fake
        .list(&ListQuery::default())
        .await
        .unwrap()
        .passengers
        .is_empty());
}
