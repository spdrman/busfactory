use busfactory_devq_core::defaults::{PoolDefaults, SHIPPED};

#[test]
fn only_a_listed_benchmark_host_pauses_and_only_while_the_default_is_on() {
    let user = "benchmark_hosts = [\"mercury\"]\n";
    let defaults = PoolDefaults::layered(SHIPPED, Some(user), None).unwrap();
    assert!(defaults.pauses_during_benchmark("mercury"));
    assert!(!defaults.pauses_during_benchmark("mars"));

    let off = PoolDefaults::layered(
        SHIPPED,
        Some("benchmark_hosts = [\"mercury\"]\npause_benchmark_hosts = false\n"),
        None,
    )
    .unwrap();
    assert!(!off.pauses_during_benchmark("mercury"));
}

#[test]
fn the_shipped_defaults_list_no_benchmark_host() {
    let defaults = PoolDefaults::layered(SHIPPED, None, None).unwrap();
    assert!(!defaults.pauses_during_benchmark("mercury"));
}
