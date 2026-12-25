use busfactory_depot_core::seat_reservations::{
    summarize, ClassSeatReservation, SeatReservationReport, SeatReservationSample, MIN_SAMPLES,
};

const MIB: u64 = 1 << 20;

fn sample(
    profile: Option<&str>,
    command: &str,
    reserved: u64,
    anon: Option<u64>,
    cpu: Option<u64>,
) -> SeatReservationSample {
    SeatReservationSample {
        key: format!("{profile:?}|{command}"),
        profile: profile.map(Into::into),
        image: "rust".into(),
        command: command.into(),
        limit_memory_bytes: reserved,
        reserved_memory_bytes: reserved,
        peak_anon_bytes: anon,
        cpu_millicores: cpu,
    }
}

fn twenty() -> Vec<SeatReservationSample> {
    (1..=20)
        .map(|n| {
            sample(
                Some("build"),
                "cargo test",
                4096 * MIB,
                Some(n * 100 * MIB),
                Some(n * 100),
            )
        })
        .collect()
}

fn only(classes: Vec<ClassSeatReservation>) -> ClassSeatReservation {
    assert_eq!(classes.len(), 1, "{classes:?}");
    classes.into_iter().next().unwrap()
}

#[test]
fn the_anonymous_peak_is_summed_up_as_p50_p95_and_max_740() {
    let class = only(summarize(&twenty()));
    let peaks = class.peak_anon_bytes.unwrap();
    assert_eq!(class.n, 20);
    assert_eq!(
        (peaks.p50, peaks.p95, peaks.max),
        (1000 * MIB, 1900 * MIB, 2000 * MIB)
    );
}

#[test]
fn cpu_is_summed_up_as_p50_and_p95_740() {
    let cpu = only(summarize(&twenty())).cpu_millicores.unwrap();
    assert_eq!((cpu.p50, cpu.p95), (1000, 1900));
}

#[test]
fn the_suggestion_is_the_p95_anonymous_peak_plus_the_fleet_margin_740() {
    let class = only(summarize(&twenty()));
    assert_eq!(class.suggested_reserve_memory_bytes, Some(2375 * MIB));
}

#[test]
fn too_few_peaks_give_no_suggestion_740() {
    let few: Vec<_> = (0..MIN_SAMPLES - 1)
        .map(|_| sample(Some("build"), "cargo test", 4096 * MIB, Some(MIB), None))
        .collect();
    let class = only(summarize(&few));
    assert_eq!(class.n as usize, MIN_SAMPLES - 1);
    assert_eq!(class.suggested_reserve_memory_bytes, None);
}

#[test]
fn a_reserve_is_suggested_from_the_tenth_measured_run_like_the_fleets_own_740() {
    let runs = |n: usize| {
        vec![
            sample(
                Some("build"),
                "cargo test",
                4096 * MIB,
                Some(800 * MIB),
                None
            );
            n
        ]
    };
    assert_eq!(
        only(summarize(&runs(9))).suggested_reserve_memory_bytes,
        None
    );
    assert_eq!(
        only(summarize(&runs(10))).suggested_reserve_memory_bytes,
        Some(1000 * MIB)
    );
}

#[test]
fn a_suggestion_the_config_would_refuse_as_above_the_limit_is_not_made_740() {
    let near = vec![
        sample(
            Some("build"),
            "cargo test",
            1024 * MIB,
            Some(1000 * MIB),
            None
        );
        20
    ];
    assert_eq!(only(summarize(&near)).suggested_reserve_memory_bytes, None);
}

#[test]
fn passengers_without_a_peak_count_in_n_but_not_in_the_numbers_740() {
    let mut samples = vec![sample(Some("build"), "cargo test", 4096 * MIB, None, None); 5];
    samples.extend((0..MIN_SAMPLES).map(|_| {
        sample(
            Some("build"),
            "cargo test",
            4096 * MIB,
            Some(800 * MIB),
            Some(500),
        )
    }));
    let class = only(summarize(&samples));
    assert_eq!(class.n as usize, 5 + MIN_SAMPLES);
    assert_eq!(class.peak_anon_bytes.unwrap().max, 800 * MIB);
    assert_eq!(class.suggested_reserve_memory_bytes, Some(1000 * MIB));
    let none = only(summarize(&samples[..5]));
    assert_eq!(
        (
            none.peak_anon_bytes,
            none.cpu_millicores,
            none.suggested_reserve_memory_bytes
        ),
        (None, None, None)
    );
}

#[test]
fn profile_image_and_command_make_separate_classes_740() {
    let mut samples = vec![
        sample(Some("build"), "cargo test", 4096 * MIB, Some(MIB), None),
        sample(Some("build"), "cargo clippy", 4096 * MIB, Some(MIB), None),
        sample(None, "cargo test", 4096 * MIB, Some(MIB), None),
        sample(Some("build"), "cargo test", 4096 * MIB, Some(MIB), None),
    ];
    let mut other_image = sample(Some("build"), "cargo test", 4096 * MIB, Some(MIB), None);
    other_image.image = "bus".into();
    other_image.key = "bus".into();
    samples.push(other_image);
    let classes = summarize(&samples);
    assert_eq!(classes.len(), 4, "{classes:?}");
    let build_test = classes
        .iter()
        .find(|c| {
            c.profile.as_deref() == Some("build") && c.command == "cargo test" && c.image == "rust"
        })
        .unwrap();
    assert_eq!(build_test.n, 2);
}

#[test]
fn the_reserved_memory_shown_is_the_newest_passengers_740() {
    let samples = [
        sample(Some("build"), "cargo test", 2048 * MIB, Some(MIB), None),
        sample(Some("build"), "cargo test", 8192 * MIB, Some(MIB), None),
    ];
    assert_eq!(only(summarize(&samples)).reserved_memory_bytes, 2048 * MIB);
}

#[test]
fn nothing_to_summarize_is_no_classes_740() {
    assert!(summarize(&[]).is_empty());
}

#[test]
fn the_text_names_each_class_with_its_numbers_and_suggestion_740() {
    let report = SeatReservationReport {
        days: 7,
        observed_at_ms: 1,
        passengers: 20,
        classes: summarize(&twenty()),
    };
    let text = report.render().join("\n");
    assert!(
        text.starts_with("last 7 days: 20 passengers in 1 classes"),
        "{text}"
    );
    for wanted in [
        "build rust cargo test",
        "4GiB",
        "1000MiB",
        "1900MiB",
        "2000MiB",
        "1.00",
        "1.90",
        "2375MiB",
    ] {
        assert!(text.contains(wanted), "{wanted} in {text}");
    }
}
