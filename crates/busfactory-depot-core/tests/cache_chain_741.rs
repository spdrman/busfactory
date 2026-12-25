use busfactory_depot_core::api::QueueResponse;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::request::Alternative;
use busfactory_depot_core::{Arch, PassengerRequest, PassengerStatus, Platform};
use serde_json::json;

const NOW: u64 = 10_000_000;
const MINUTE: u64 = 60_000;

async fn waiting(key: &str, arch: Arch, waited_ms: u64, blocked: bool) -> PassengerStatus {
    let client = FakeClient::default();
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let id = client.submit(&request).await.unwrap().ticket_id;
    let mut status = client.status(id).await.unwrap();
    status.request.cache_key = Some(key.into());
    status.request.platform = Platform { arch };
    status.trip.created_at_ms = NOW - waited_ms;
    status.reason = blocked.then(|| {
        format!("waits for passenger {id} on cache key {key}; submit without the key to run now")
    });
    status
}

fn queue(passengers: &[PassengerStatus]) -> QueueResponse {
    QueueResponse::build(&DepotConfig::default(), &[], passengers, None, 0, NOW)
}

#[tokio::test]
async fn three_passengers_waiting_on_one_cache_key_make_the_queue_warn_741() {
    let passengers = vec![
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
    ];
    let queue = queue(&passengers);
    assert_eq!(queue.cache_chains.len(), 1);
    assert_eq!(queue.cache_chains[0].waiting, 3);
    let warning = queue.warning().expect("a warning");
    assert!(
        warning.contains("pr-7") && warning.contains("3 waiting"),
        "{warning}"
    );
}

#[tokio::test]
async fn two_young_waiters_are_counted_but_do_not_warn_741() {
    let passengers = vec![
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Amd64, 2 * MINUTE, true).await,
    ];
    let queue = queue(&passengers);
    assert_eq!(queue.cache_chains.len(), 1);
    assert_eq!(queue.cache_chains[0].waiting, 2);
    assert_eq!(queue.cache_chains[0].oldest_wait_ms, 2 * MINUTE);
    assert!(!queue.warning().unwrap_or_default().contains("pr-7"));
}

#[tokio::test]
async fn one_waiter_older_than_ten_minutes_warns_and_ten_exactly_does_not_741() {
    let old = queue(&[waiting("pr-8", Arch::Arm64, 10 * MINUTE + 1, true).await]);
    assert!(old.warning().unwrap_or_default().contains("pr-8"));
    let edge = queue(&[waiting("pr-8", Arch::Arm64, 10 * MINUTE, true).await]);
    assert!(!edge.warning().unwrap_or_default().contains("pr-8"));
}

#[tokio::test]
async fn keyed_passengers_that_wait_for_something_else_are_not_a_chain_741() {
    let passengers = vec![
        waiting("pr-9", Arch::Amd64, 30 * MINUTE, false).await,
        waiting("pr-9", Arch::Amd64, 30 * MINUTE, false).await,
        waiting("pr-9", Arch::Amd64, 30 * MINUTE, false).await,
    ];
    let queue = queue(&passengers);
    assert!(queue.cache_chains.is_empty());
    assert!(!queue.warning().unwrap_or_default().contains("pr-9"));
}

#[tokio::test]
async fn keys_and_architectures_are_counted_apart_741() {
    let passengers = vec![
        waiting("a", Arch::Amd64, MINUTE, true).await,
        waiting("a", Arch::Amd64, MINUTE, true).await,
        waiting("a", Arch::Arm64, MINUTE, true).await,
        waiting("b", Arch::Amd64, MINUTE, true).await,
    ];
    let queue = queue(&passengers);
    let counts: Vec<(&str, &str, u32)> = queue
        .cache_chains
        .iter()
        .map(|c| {
            (
                c.cache_key.as_str(),
                c.arches.first().map_or("", |a| a.as_str()),
                c.waiting,
            )
        })
        .collect();
    assert_eq!(
        counts,
        [("a", "amd64", 2), ("a", "arm64", 1), ("b", "amd64", 1)]
    );
    assert!(!queue.warning().unwrap_or_default().contains("piling up"));
}

#[tokio::test]
async fn the_chain_warning_sits_beside_the_capacity_warning_741() {
    let passengers = vec![
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
    ];
    let warning = queue(&passengers).warning().unwrap();
    assert!(warning.contains("pr-7"), "{warning}");
    assert!(warning.contains("queue timeout"), "{warning}");
}

#[tokio::test]
async fn an_old_queue_reply_without_chains_still_parses_741() {
    let reply = json!({
        "queued": 0, "outstanding": 0, "accepted_limit": 1, "per_project_limit": 1,
        "queue_timeout_seconds": 60, "startable_within_timeout": 0, "profiles": [],
        "head": null, "observed_at_ms": 1
    });
    let parsed: QueueResponse = serde_json::from_value(reply).unwrap();
    assert!(parsed.cache_chains.is_empty());
    let sent = serde_json::to_value(&parsed).unwrap();
    assert!(sent.get("cache_chains").is_none());
}

#[tokio::test]
async fn portable_passengers_and_pinned_ones_behind_one_key_are_one_chain_741() {
    let portable = |mut passenger: PassengerStatus| {
        passenger.request.alternatives = [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]
            .into_iter()
            .map(|(image, arch)| Alternative {
                image: image.into(),
                platform: Platform { arch },
            })
            .collect();
        passenger
    };
    let passengers = vec![
        waiting("pr-7", Arch::Amd64, MINUTE, true).await,
        waiting("pr-7", Arch::Arm64, 2 * MINUTE, true).await,
        portable(waiting("pr-7", Arch::Amd64, MINUTE, true).await),
        waiting("pr-8", Arch::Arm64, MINUTE, true).await,
    ];
    let queue = queue(&passengers);
    let counts: Vec<(&str, u32, u64)> = queue
        .cache_chains
        .iter()
        .map(|c| (c.cache_key.as_str(), c.waiting, c.oldest_wait_ms))
        .collect();
    assert_eq!(counts, [("pr-7", 3, 2 * MINUTE), ("pr-8", 1, MINUTE)]);
    let warning = queue.warning().unwrap_or_default();
    assert!(
        warning.contains("pr-7 (amd64, arm64) has 3 waiting"),
        "{warning}"
    );
}
