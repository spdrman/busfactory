use busfactory_depot_core::estimates::{summarize, Estimate, EstimateSample, OVER_FACTOR};
use busfactory_depot_core::passenger::TripStatus;
use busfactory_depot_core::seat_reservations::SeatReservationSample;
use busfactory_depot_core::{PassengerRequest, PassengerState, TripId};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

fn request(memory: u64, cpu_nanos: u64) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpu_nanos, "memory_bytes": memory},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

fn trip(anon: Option<u64>, peak: Option<u64>, cpu_usec: Option<u64>, run_ms: u64) -> TripStatus {
    TripStatus {
        id: TripId::new(),
        number: 1,
        state: PassengerState::Succeeded,
        bus_id: None,
        created_at_ms: 0,
        started_at_ms: Some(1_000),
        finished_at_ms: Some(1_000 + run_ms),
        outcome: None,
        peak_memory_bytes: peak,
        peak_anon_bytes: anon,
        cpu_usec,
        freed_bytes: None,
        leftover_note: None,
        cache_start: None,
        reserved_memory_bytes: None,
        last_borrower_at_ms: None,
    }
}

fn peaks(values: &[u64]) -> Vec<u64> {
    values.iter().map(|v| v * MIB).collect()
}

#[test]
fn the_estimate_of_a_finished_passenger_holds_asked_measured_and_suggested_1027() {
    let class = peaks(&[1000, 1100, 1200, 1300, 1400, 1500, 1600, 1700, 1800, 2000]);
    let estimate = Estimate::of(
        &request(10 * GIB, 4_000_000_000),
        &trip(Some(1500 * MIB), Some(9 * GIB), Some(9_000_000), 10_000),
        &class,
    )
    .expect("a finished passenger with a measured peak has an estimate");
    assert_eq!(estimate.asked_memory_bytes, 10 * GIB);
    assert_eq!(estimate.asked_cpu_millicores, 4000);
    assert_eq!(estimate.peak_anon_bytes, Some(1500 * MIB));
    assert_eq!(estimate.peak_memory_bytes, Some(9 * GIB));
    assert_eq!(estimate.used_cpu_millicores, Some(900));
    assert_eq!(estimate.samples, 10);
    assert!(estimate.over_asked);
}

#[test]
fn the_suggestion_is_the_class_anon_p95_plus_a_quarter_rounded_up_1027() {
    let class = peaks(&[1000, 1100, 1200, 1300, 1400, 1500, 1600, 1700, 1800, 2000]);
    let estimate = Estimate::of(
        &request(10 * GIB, 1_000_000_000),
        &trip(Some(1500 * MIB), None, None, 10_000),
        &class,
    )
    .unwrap();
    let wanted = estimate.suggested_memory_bytes.unwrap();
    assert!(
        wanted >= 2500 * MIB,
        "2000MiB plus 25% is 2500MiB, got {wanted}"
    );
    assert!(
        wanted < 2500 * MIB + 256 * MIB,
        "rounded up, but not by much: {wanted}"
    );
    assert_eq!(wanted % (64 * MIB), 0, "a round number: {wanted}");
}

#[test]
fn an_ask_within_twice_the_p95_is_not_flagged_1027() {
    let class = peaks(&[1000, 1100, 1200, 1300, 1400, 1500, 1600, 1700, 1800, 2000]);
    let estimate = Estimate::of(
        &request(3 * GIB, 1_000_000_000),
        &trip(Some(1500 * MIB), None, None, 10_000),
        &class,
    )
    .unwrap();
    assert!(!estimate.over_asked);
    assert_eq!(OVER_FACTOR, 2);
}

#[test]
fn a_passenger_with_no_measurement_has_no_estimate_1027() {
    assert!(Estimate::of(
        &request(GIB, 1_000_000_000),
        &trip(None, None, None, 10_000),
        &[]
    )
    .is_none());
}

#[test]
fn the_line_names_every_number_and_says_peak_memory_includes_cache_1027() {
    let class = peaks(&[1000, 1100, 1200, 1300, 1400, 1500, 1600, 1700, 1800, 2000]);
    let estimate = Estimate::of(
        &request(10 * GIB, 4_000_000_000),
        &trip(Some(1500 * MIB), Some(9 * GIB), Some(9_000_000), 10_000),
        &class,
    )
    .unwrap();
    let line = estimate.line();
    assert!(!line.contains('\n'), "{line}");
    for part in [
        "asked 10GiB",
        "4 cpu",
        "peak_anon 1500MiB",
        "peak_memory 9GiB (includes cache)",
        "cpu used 0.90",
        "suggest",
    ] {
        assert!(line.contains(part), "{part} is missing from {line}");
    }
    assert!(line.contains("2x"), "an over-ask says so: {line}");
}

fn sample(
    profile: &str,
    class: Option<&str>,
    submitter: Option<&str>,
    ask: u64,
    anon: u64,
) -> EstimateSample {
    EstimateSample {
        class: class.map(Into::into),
        submitter: submitter.map(Into::into),
        asked_cpu_millicores: 4000,
        seat: SeatReservationSample {
            key: format!("{profile}|{class:?}"),
            profile: Some(profile.into()),
            image: "rust".into(),
            command: "cargo test".into(),
            limit_memory_bytes: ask,
            reserved_memory_bytes: ask,
            peak_anon_bytes: Some(anon),
            cpu_millicores: Some(900),
        },
    }
}

fn mixed() -> Vec<EstimateSample> {
    let mut samples = Vec::new();
    for _ in 0..8 {
        samples.push(sample(
            "unit-test",
            Some("a"),
            Some("alice"),
            10 * GIB,
            2 * GIB,
        ));
    }
    for _ in 0..8 {
        samples.push(sample(
            "unit-test",
            Some("a"),
            Some("bob"),
            3 * GIB,
            2 * GIB,
        ));
    }
    for _ in 0..8 {
        samples.push(sample("build", None, Some("alice"), 4 * GIB, 3 * GIB));
    }
    samples
}

#[test]
fn rows_split_by_profile_class_and_submitter_and_flag_the_over_askers_1027() {
    let report = summarize(&mixed(), 7, 1000, 30);
    assert_eq!((report.days, report.passengers), (7, 24));
    assert_eq!(report.rows.len(), 3, "{:?}", report.rows);
    let alice = report
        .rows
        .iter()
        .find(|r| {
            r.submitter.as_deref() == Some("alice") && r.profile.as_deref() == Some("unit-test")
        })
        .unwrap();
    assert_eq!((alice.n, alice.over_asked), (8, 8));
    assert_eq!(alice.asked_memory_bytes, 10 * GIB);
    assert_eq!(alice.peak_anon_p95_bytes, Some(2 * GIB));
    let bob = report
        .rows
        .iter()
        .find(|r| r.submitter.as_deref() == Some("bob"))
        .unwrap();
    assert_eq!(bob.over_asked, 0);
    assert_eq!((report.over_asked, report.judged), (8, 24));
    assert_eq!(report.over_asked_percent, 33);
}

#[test]
fn the_worst_list_names_only_flagged_rows_biggest_excess_first_1027() {
    let report = summarize(&mixed(), 7, 1000, 30);
    assert_eq!(report.worst.len(), 1, "{:?}", report.worst);
    assert_eq!(report.worst[0].submitter.as_deref(), Some("alice"));
    assert_eq!(report.worst[0].profile.as_deref(), Some("unit-test"));
    assert_eq!(report.worst[0].excess_bytes, 8 * 8 * GIB);
}

#[test]
fn the_warning_follows_the_configured_share_1027() {
    let over_30 = summarize(&mixed(), 7, 1000, 30);
    let said = over_30.warning().expect("33 percent is over 30");
    assert!(said.contains("33%") && said.contains("30%"), "{said}");
    assert!(summarize(&mixed(), 7, 1000, 40).warning().is_none());
}

#[test]
fn too_few_measurements_judge_nobody_1027() {
    let few: Vec<_> = (0..3)
        .map(|_| sample("build", None, None, 10 * GIB, GIB))
        .collect();
    let report = summarize(&few, 7, 1000, 30);
    assert_eq!((report.judged, report.over_asked), (0, 0));
    assert!(report.warning().is_none());
}

#[test]
fn the_rendering_has_a_line_per_row_and_a_worst_section_1027() {
    let lines = summarize(&mixed(), 7, 1000, 30).render().join("\n");
    for part in [
        "unit-test",
        "alice",
        "bob",
        "peak_anon",
        "suggest",
        "over 2x",
        "worst",
    ] {
        assert!(lines.contains(part), "{part} is missing:\n{lines}");
    }
}

#[test]
fn an_estimates_reply_with_fields_this_client_does_not_know_still_reads_1027() {
    let mut reply = serde_json::to_value(summarize(&[], 7, 1, 30)).unwrap();
    reply
        .as_object_mut()
        .unwrap()
        .insert("added_later".into(), 1.into());
    let read: busfactory_depot_core::estimates::EstimatesReport =
        serde_json::from_value(reply).unwrap();
    assert_eq!(read.days, 7);
}
