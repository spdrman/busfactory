use busfactory_depot_core::bus::{Availability, BusInfo, Platform};
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::resources::ResourceRequest;

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn bus(total: ResourceRequest, reserved: Option<ResourceRequest>) -> BusInfo {
    BusInfo {
        id: "w".into(),
        hostname: "mars".into(),
        platform: Platform::default(),
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved,
        observed_at_ms: 0,
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        ineligible_reasons: Vec::new(),
    }
}

fn config(text: &str) -> Result<DepotConfig, busfactory_depot_core::DepotError> {
    DepotConfig::parse(text)
}

fn spec(profile: &str) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        profile: Some(profile.into()),
        ..PassengerSpec::default()
    }
}

#[test]
fn a_profile_can_reserve_less_memory_than_it_may_use() {
    let config = config(
        "[fleet]\nmax_memory_overcommit = 2.0\n[profiles.pw]\ncpu = 2\nmemory = \"6GiB\"\nreserve_memory = \"3GiB\"\nexecution_timeout_seconds = 600\n",
    )
    .unwrap();
    let request = config.request(spec("pw")).unwrap();
    assert_eq!(request.resources, size(2, 6));
    assert_eq!(request.reserve_memory_bytes, Some(3 * GIB));
    assert_eq!(request.seat_reservation(), size(2, 3));
}

#[test]
fn without_a_reserve_the_whole_limit_is_reserved() {
    let config = config("").unwrap();
    let request = config.request(spec("unit-test")).unwrap();
    assert_eq!(request.reserve_memory_bytes, None);
    assert_eq!(request.seat_reservation(), request.resources);
}

#[test]
fn a_reserve_above_the_limit_is_refused() {
    let error = config(
        "[profiles.pw]\ncpu = 2\nmemory = \"2GiB\"\nreserve_memory = \"3GiB\"\nexecution_timeout_seconds = 600\n",
    )
    .unwrap_err();
    assert!(error.message.contains("profiles.pw"), "{}", error.message);
}

#[test]
fn a_reserve_deeper_than_the_fleet_overcommit_allows_is_refused() {
    let error = config(
        "[fleet]\nmax_memory_overcommit = 1.5\n[profiles.pw]\ncpu = 2\nmemory = \"6GiB\"\nreserve_memory = \"2GiB\"\nexecution_timeout_seconds = 600\n",
    )
    .unwrap_err();
    assert!(error.message.contains("overcommit"), "{}", error.message);
}

#[test]
fn the_built_in_profiles_ask_for_at_most_two_gib_per_cpu() {
    let config = config("").unwrap();
    for name in [
        "lint",
        "unit-test",
        "build",
        "integration",
        "e2e",
        "release-build",
    ] {
        let request = config.request(spec(name)).unwrap();
        assert!(
            request.resources.memory_bytes <= 2 * GIB * request.resources.nano_cpus / 1_000_000_000,
            "{name} asks for {:?}",
            request.resources
        );
    }
}

#[test]
fn a_bus_says_which_resource_runs_out_first() {
    let full_memory = bus(size(27, 27), Some(size(12, 27)));
    assert_eq!(
        full_memory.bound().as_deref(),
        Some("memory-bound: 100% mem, 44% cpu")
    );
    let full_cpu = bus(size(10, 100), Some(size(10, 20)));
    assert_eq!(
        full_cpu.bound().as_deref(),
        Some("cpu-bound: 100% cpu, 20% mem")
    );
}

#[test]
fn a_balanced_or_unknown_bus_is_not_called_bound() {
    assert_eq!(bus(size(10, 10), Some(size(5, 5))).bound(), None);
    assert_eq!(bus(size(10, 10), Some(size(9, 9))).bound(), None);
    assert_eq!(bus(size(10, 10), None).bound(), None);
}

#[test]
fn a_profile_far_from_every_buses_shape_is_warned_about() {
    let config =
        config("[profiles.pw]\ncpu = 2\nmemory = \"6GiB\"\nexecution_timeout_seconds = 600\n")
            .unwrap();
    let warnings = config.profile_shape_warnings(&[bus(size(27, 27), None)]);
    assert!(warnings.iter().any(|w| w.contains("pw")), "{warnings:?}");
}

#[test]
fn a_profile_that_suits_a_bus_is_not_warned_about() {
    let config = config("").unwrap();
    let buses = [bus(size(8, 16), None)];
    assert_eq!(config.profile_shape_warnings(&buses), Vec::<String>::new());
}
