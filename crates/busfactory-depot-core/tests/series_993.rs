use busfactory_depot_core::api::{FleetStatus, QueueResponse, SeriesResponse};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::stats::{self, Bucket, BusPoint, Load, State};
use busfactory_depot_core::ErrorCode;
use serde_json::Value;

#[derive(serde::Deserialize)]
struct OldQueue {
    queued: u32,
    outstanding: u32,
}

fn with_queues() -> Load {
    let mut load = Load {
        state: State::Busy,
        queued: 3,
        ..Load::default()
    };
    load.queues.insert(
        "bench".into(),
        Load {
            state: State::Held,
            waiting_by_rule: 3,
            ..Load::default()
        },
    );
    load
}

#[test]
fn the_overload_key_is_above_zero_and_below_the_queue_timeout_and_names_itself_993() {
    for text in [
        "[fleet]\noverload_clear_seconds = 0",
        "[fleet]\noverload_clear_seconds = 14400",
        "[fleet]\noverload_clear_seconds = 20000",
        "[limits]\nqueue_timeout_seconds = 1800\n[fleet]\npin_after_seconds = 600\noverload_clear_seconds = 1800",
    ] {
        let e = DepotConfig::parse(text).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidConfig, "{text}");
        assert!(
            e.message.contains("fleet.overload_clear_seconds"),
            "{text}: {e}"
        );
    }
    let ok = DepotConfig::parse("[fleet]\noverload_clear_seconds = 1200").unwrap();
    assert_eq!(ok.overload_clear_seconds(), 1200);
}

#[test]
fn the_overload_threshold_defaults_to_an_hour_and_never_breaks_a_short_queue_timeout_993() {
    assert_eq!(DepotConfig::default().overload_clear_seconds(), 3600);
    let short = DepotConfig::parse(
        "[limits]\nqueue_timeout_seconds = 1800\n[fleet]\npin_after_seconds = 600",
    )
    .unwrap();
    assert_eq!(short.overload_clear_seconds(), 900);
}

#[test]
fn a_series_folded_from_partial_buckets_is_partial_993() {
    let quiet = Bucket::default();
    let gap = Bucket {
        partial: true,
        ..Bucket::default()
    };
    assert!(!stats::downsample(&[quiet.clone(), quiet.clone()]).partial);
    assert!(stats::downsample(&[quiet.clone(), gap, quiet]).partial);
}

#[test]
fn an_old_client_reads_replies_that_carry_a_load_with_queues_993() {
    let status = FleetStatus {
        load: Some(with_queues()),
        ..FleetStatus::default()
    };
    let queue = QueueResponse {
        queued: 3,
        outstanding: 3,
        load: Some(with_queues()),
        ..QueueResponse::default()
    };
    let old: OldQueue = serde_json::from_str(&serde_json::to_string(&queue).unwrap()).unwrap();
    assert_eq!((old.queued, old.outstanding), (3, 3));
    let value: Value = serde_json::to_value(&status).unwrap();
    assert_eq!(value["load"]["queues"]["bench"]["state"], "held");
    let back: FleetStatus = serde_json::from_value(value).unwrap();
    assert_eq!(back.load, Some(with_queues()));
}

#[test]
fn a_reply_from_a_coordinator_without_load_still_reads_and_says_nothing_of_it_993() {
    let mut value = serde_json::to_value(FleetStatus::default()).unwrap();
    assert!(value.get("load").is_none());
    value.as_object_mut().unwrap().remove("report_fields");
    let read: FleetStatus = serde_json::from_value(value).unwrap();
    assert_eq!(read.load, None);
    let empty = serde_json::to_value(Load::default()).unwrap();
    assert!(empty.get("queues").is_none());
}

#[test]
fn every_field_of_the_series_reply_and_of_a_load_with_queues_is_in_numbers_md_993() {
    fn keys(value: &Value, into: &mut Vec<String>) {
        if let Value::Object(map) = value {
            for (name, inner) in map {
                into.push(name.clone());
                keys(inner, into);
            }
        }
    }
    let mut fields = Vec::new();
    keys(&serde_json::to_value(with_queues()).unwrap(), &mut fields);
    keys(
        &serde_json::to_value(BusPoint::default()).unwrap(),
        &mut fields,
    );
    keys(
        &serde_json::to_value(Bucket::default()).unwrap(),
        &mut fields,
    );
    keys(
        &serde_json::to_value(SeriesResponse {
            queue: Some("bench".into()),
            ..SeriesResponse::default()
        })
        .unwrap(),
        &mut fields,
    );
    fields.retain(|field| field != "bench");
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/depot/NUMBERS.md"
    ))
    .unwrap();
    let rows: Vec<Vec<&str>> = text
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(|line| line.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    for field in [
        "queues",
        "partial",
        "reserved_cpu_millis",
        "measured_cpu_busy_pct",
        "window",
        "step_ms",
        "points",
        "buses",
    ] {
        assert!(
            fields.contains(&field.to_string()),
            "{field} is not a field"
        );
    }
    for field in fields {
        let row = rows
            .iter()
            .find(|cells| cells.first().copied() == Some(format!("`{field}`").as_str()));
        let row = row.unwrap_or_else(|| panic!("{field} is not in docs/depot/NUMBERS.md"));
        assert!(!row[1].is_empty(), "{field} has no unit");
    }
}
