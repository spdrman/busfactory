#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::commands::{describe_lines, list_lines};
use busfactory_depot_core::api::ListPage;
use busfactory_depot_core::report::KeepStart;
use busfactory_depot_core::{PassengerRequest, TicketId};
use rig::{request, rig_with, Rig};
use serde_json::{json, Value};

async fn keyed_rig() -> Rig {
    rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
    })
    .await
}

fn passenger(id: &str, extra: Value) -> PassengerRequest {
    let mut body = serde_json::to_value(request(id, &[])).unwrap();
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn finished(rig: &Rig, id: &str, extra: Value, start: Option<&str>) -> TicketId {
    let a = rig.start(passenger(id, extra)).await;
    let mut report = serde_json::to_value(a.exited(rig, 0)).unwrap();
    if let Some(start) = start {
        report["keep"] = json!({"start": start, "generation": 2, "bytes": 10});
    }
    let body = serde_json::to_vec(&report).unwrap();
    let status = rig
        .send(
            reqwest::Method::POST,
            format!("{}/report", a.base),
            &a.token,
            body,
        )
        .await;
    assert_eq!(status, 200);
    rig.finish(&a, 0).await;
    a.passenger
}

#[tokio::test]
async fn a_keyed_passenger_shows_whether_it_started_warm_or_cold_697() {
    let rig = keyed_rig().await;
    let key = json!({"cache_key": "feature-x"});
    for (id, start, want) in [
        ("a", "cold", KeepStart::Cold),
        ("b", "warm", KeepStart::Warm),
        ("c", "repaired", KeepStart::Repaired),
        ("d", "wiped", KeepStart::Wiped),
    ] {
        let done = finished(&rig, id, key.clone(), Some(start)).await;
        assert_eq!(rig.status(done).trip.cache_start, Some(want), "{id}");
    }
}

#[tokio::test]
async fn an_unkeyed_passenger_has_no_cache_start_and_the_json_leaves_it_out_697() {
    let rig = keyed_rig().await;
    let done = finished(&rig, "a", json!({}), None).await;
    let status = rig.status(done);
    assert_eq!(status.trip.cache_start, None);
    assert!(serde_json::to_value(&status).unwrap()["trip"]
        .get("cache_start")
        .is_none());
}

#[tokio::test]
async fn status_and_list_print_the_cache_start_697() {
    let rig = keyed_rig().await;
    let warm = finished(&rig, "a", json!({"cache_key": "feature-x"}), Some("warm")).await;
    let plain = finished(&rig, "b", json!({}), None).await;
    let (warm, plain) = (rig.status(warm), rig.status(plain));
    let lines = describe_lines(&warm);
    assert!(lines.iter().any(|l| l == "cache    warm"), "{lines:?}");
    assert!(!describe_lines(&plain)
        .iter()
        .any(|l| l.starts_with("cache ")));
    let page = ListPage {
        passengers: vec![warm, plain],
        next_cursor: None,
        observed_at_ms: 0,
        buses: Vec::new(),
    };
    let rows = list_lines(&page);
    assert!(rows[0].contains("CACHE"), "{rows:?}");
    assert!(rows[1].contains("warm"), "{rows:?}");
    assert!(!rows[2].contains("warm"), "{rows:?}");
}
