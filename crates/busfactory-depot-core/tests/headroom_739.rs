use busfactory_depot_core::bus::LoadReport;
use busfactory_depot_core::config::{DepotConfig, DeriveReserve};
use busfactory_depot_core::headroom::{self, Backoff, Trip, BUS_BACKOFF_MS, CLASS_BACKOFF_MS};
use busfactory_depot_core::{hardware, PassengerRequest};

const GIB: u64 = 1 << 30;

fn request(
    limit_gib: u64,
    reserve_gib: Option<u64>,
    profile: Option<&str>,
    argv: &[&str],
) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": argv,
        "image": "rust",
        "profile": profile,
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": limit_gib * GIB},
        "reserve_memory_bytes": reserve_gib.map(|g| g * GIB),
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

fn trip(class: &str, bus: &str, now: u64) -> Trip {
    Trip {
        class: class.into(),
        bus: bus.into(),
        passenger: "j".into(),
        why: "oom".into(),
        class_until_ms: now + CLASS_BACKOFF_MS,
        bus_until_ms: now + BUS_BACKOFF_MS,
    }
}

#[test]
fn issue_739_the_gap_is_the_limit_minus_the_reserve() {
    assert_eq!(
        headroom::gap(&request(8, Some(1), None, &["cargo", "test"])),
        7 * GIB
    );
    assert_eq!(
        headroom::gap(&request(8, None, None, &["cargo", "test"])),
        0
    );
    assert_eq!(
        headroom::gap(&request(8, Some(8), None, &["cargo", "test"])),
        0
    );
}

#[test]
fn issue_739_a_passenger_fits_when_the_gaps_already_there_plus_its_own_stay_within_what_is_available(
) {
    assert!(headroom::fits(10 * GIB, 3 * GIB, 7 * GIB));
    assert!(!headroom::fits(10 * GIB, 3 * GIB, 7 * GIB + 1));
    assert!(!headroom::fits(0, 0, 1));
    assert!(headroom::fits(0, 0, 0));
}

#[test]
fn issue_739_the_wait_names_the_bus_and_the_reason() {
    assert_eq!(
        headroom::wait("mars", None, Some(10 * GIB), 0, 7 * GIB),
        None
    );
    let short = headroom::wait("mars", None, Some(4 * GIB), 0, 7 * GIB).unwrap();
    assert!(
        short.contains("mars") && short.contains("headroom"),
        "{short}"
    );
    let silent = headroom::wait("mars", None, None, 0, 7 * GIB).unwrap();
    assert!(
        silent.contains("mars") && silent.contains("memory reading"),
        "{silent}"
    );
    let backed = headroom::wait(
        "mars",
        Some("2026-12-24T01:00:00Z".into()),
        Some(100 * GIB),
        0,
        7 * GIB,
    )
    .unwrap();
    assert!(
        backed.contains("mars") && backed.contains("no overcommit until 2026-12-24T01:00:00Z"),
        "{backed}"
    );
}

#[test]
fn issue_739_a_trip_holds_the_class_for_a_day_and_the_bus_for_an_hour() {
    let mut backoff = Backoff::default();
    let now = 1_000_000;
    assert!(!backoff.class_held("c", now));
    assert_eq!(backoff.bus_until("n", now), None);
    backoff.apply(&trip("c", "n", now));
    assert!(backoff.class_held("c", now + CLASS_BACKOFF_MS - 1));
    assert!(!backoff.class_held("c", now + CLASS_BACKOFF_MS));
    assert!(!backoff.class_held("other", now));
    assert_eq!(
        backoff.bus_until("n", now + BUS_BACKOFF_MS - 1),
        Some(now + BUS_BACKOFF_MS)
    );
    assert_eq!(backoff.bus_until("n", now + BUS_BACKOFF_MS), None);
    assert_eq!(backoff.bus_until("m", now), None);
}

#[test]
fn issue_739_a_second_trip_never_shortens_the_first() {
    let mut backoff = Backoff::default();
    backoff.apply(&trip("c", "n", 2_000_000));
    backoff.apply(&trip("c", "n", 1_000_000));
    assert!(backoff.class_held("c", 2_000_000 + CLASS_BACKOFF_MS - 1));
    assert_eq!(
        backoff.bus_until("n", 2_000_000),
        Some(2_000_000 + BUS_BACKOFF_MS)
    );
}

#[test]
fn issue_739_a_trip_survives_the_audit_round_trip() {
    let t = trip("c", "n", 5);
    let again: Trip = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    assert_eq!(again, t);
}

#[test]
fn issue_739_derive_reserve_defaults_to_suggest_and_takes_apply() {
    assert_eq!(
        DepotConfig::parse("").unwrap().fleet.derive_reserve,
        DeriveReserve::Suggest
    );
    let apply = DepotConfig::parse("[fleet]\nderive_reserve = \"apply\"\n").unwrap();
    assert_eq!(apply.fleet.derive_reserve, DeriveReserve::Apply);
    let suggest = DepotConfig::parse("[fleet]\nderive_reserve = \"suggest\"\n").unwrap();
    assert_eq!(suggest.fleet.derive_reserve, DeriveReserve::Suggest);
}

#[test]
fn issue_739_an_unknown_derive_reserve_is_refused() {
    assert!(DepotConfig::parse("[fleet]\nderive_reserve = \"always\"\n").is_err());
}

#[test]
fn issue_739_meminfo_gives_the_available_memory_in_bytes() {
    let meminfo =
        "MemTotal:       32768000 kB\nMemFree:         1000 kB\nMemAvailable:   20480000 kB\n";
    assert_eq!(
        hardware::memory_available_bytes(meminfo),
        Some(20_480_000 * 1024)
    );
    assert_eq!(hardware::memory_available_bytes("MemTotal: 1 kB\n"), None);
}

#[test]
fn issue_739_a_load_report_carries_the_available_memory_and_an_old_one_still_parses() {
    let old: LoadReport =
        serde_json::from_str(r#"{"cpu_pct":1,"io_pct":2,"memory_pct":3,"load1_x100":4}"#).unwrap();
    assert_eq!(old.mem_available_bytes, None);
    let report = LoadReport {
        mem_available_bytes: Some(7),
        ..old
    };
    let again: LoadReport = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
    assert_eq!(again.mem_available_bytes, Some(7));
}
