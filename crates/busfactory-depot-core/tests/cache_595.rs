use busfactory_depot_core::cache::{parse_sccache_stats, plan, CacheReport};
use busfactory_depot_core::config::DepotConfig;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| n.to_string()).collect()
}

fn volumes(fleet: &str, who: &str, list: &[&str]) -> Vec<String> {
    plan(fleet, who, &names(list))
        .0
        .into_iter()
        .map(|m| m.volume)
        .collect()
}

#[test]
fn a_profile_can_ask_for_named_caches() {
    let text = "[profiles.unit-test]\ncpu = 2\nmemory = \"4GiB\"\nexecution_timeout_seconds = 600\ncaches = [\"cargo-registry\", \"sccache\"]\n";
    let config = DepotConfig::parse(text).unwrap();
    assert_eq!(
        config.profile("unit-test").unwrap().caches,
        ["cargo-registry", "sccache"]
    );
}

#[test]
fn the_starter_profiles_ask_for_no_cache() {
    let config = DepotConfig::default();
    assert!(config.profile("unit-test").unwrap().caches.is_empty());
}

#[test]
fn a_cache_nobody_defined_is_refused_so_a_typo_cannot_go_unnoticed() {
    let text = "[profiles.t]\ncpu = 2\nmemory = \"4GiB\"\nexecution_timeout_seconds = 600\ncaches = [\"cargo-regsitry\"]\n";
    let e = DepotConfig::parse(text).unwrap_err();
    assert!(e.message.contains("cargo-regsitry"), "{}", e.message);
    assert!(e.message.contains("cargo-registry"), "{}", e.message);
}

#[test]
fn the_cargo_registry_cache_covers_registry_and_git_under_the_cargo_home() {
    let (mounts, env) = plan("local", "alice", &names(&["cargo-registry"]));
    let targets: Vec<&str> = mounts.iter().map(|m| m.target.as_str()).collect();
    assert_eq!(
        targets,
        ["/home/depot/.cargo/registry", "/home/depot/.cargo/git"]
    );
    assert!(env.is_empty());
}

#[test]
fn the_sccache_cache_sets_the_wrapper_the_directory_and_a_size_cap() {
    let (mounts, env) = plan("local", "alice", &names(&["sccache"]));
    assert_eq!(mounts.len(), 1);
    assert_eq!(mounts[0].target, "/home/depot/.sccache");
    assert_eq!(env["SCCACHE_DIR"], "/home/depot/.sccache");
    assert_eq!(env["RUSTC_WRAPPER"], "sccache");
    assert!(!env["SCCACHE_CACHE_SIZE"].is_empty());
}

#[test]
fn no_caches_means_no_mounts_and_no_environment() {
    let (mounts, env) = plan("local", "alice", &[]);
    assert!(mounts.is_empty() && env.is_empty());
}

#[test]
fn one_principal_never_shares_a_volume_with_another() {
    let all = ["cargo-registry", "sccache"];
    let alice = volumes("local", "alice", &all);
    let bob = volumes("local", "bob", &all);
    assert_eq!(alice.len(), 3);
    assert!(alice.iter().all(|v| !bob.contains(v)), "{alice:?} {bob:?}");
    assert_eq!(
        alice,
        volumes("local", "alice", &all),
        "stable between passengers"
    );
}

#[test]
fn one_fleet_never_shares_a_volume_with_another() {
    assert_ne!(
        volumes("one", "alice", &["sccache"]),
        volumes("two", "alice", &["sccache"])
    );
}

#[test]
fn principals_that_only_differ_in_odd_characters_stay_apart_and_names_stay_valid() {
    let dotted = volumes("local", "a.b", &["sccache"]);
    let dashed = volumes("local", "a-b", &["sccache"]);
    let spaced = volumes("local", "A B/ops", &["sccache"]);
    assert_ne!(dotted, dashed);
    for name in dotted.iter().chain(&dashed).chain(&spaced) {
        assert!(
            name.starts_with("depot-cache-")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
            "{name}"
        );
    }
}

#[test]
fn hits_and_misses_come_out_of_the_sccache_json() {
    let json = r#"{"stats":{"compile_requests":9,"cache_hits":{"counts":{"Rust":3,"C/C++":1},"adv_counts":{}},"cache_misses":{"counts":{"Rust":1},"adv_counts":{}}}}"#;
    let report = parse_sccache_stats(json).unwrap();
    assert_eq!(
        report,
        CacheReport {
            hits: 4,
            misses: 1,
            ..CacheReport::default()
        }
    );
    assert!((report.hit_rate() - 0.8).abs() < 1e-9);
}

#[test]
fn older_sccache_prints_the_stats_without_the_wrapper_object() {
    let json = r#"{"cache_hits":{"counts":{"Rust":2}},"cache_misses":{"counts":{"Rust":2}}}"#;
    assert_eq!(
        parse_sccache_stats(json),
        Some(CacheReport {
            hits: 2,
            misses: 2,
            ..CacheReport::default()
        })
    );
}

#[test]
fn nothing_that_is_not_sccache_json_makes_a_report() {
    assert_eq!(parse_sccache_stats("sccache: command not found"), None);
    assert_eq!(parse_sccache_stats("{}"), None);
}

#[test]
fn a_run_with_no_cacheable_work_has_a_zero_rate_not_nan() {
    assert_eq!(CacheReport::default().hit_rate(), 0.0);
}

#[test]
fn the_durations_come_out_of_the_sccache_json_in_milliseconds() {
    let json = r#"{"stats":{"cache_hits":{"counts":{"Rust":3}},"cache_misses":{"counts":{"Rust":1}},"cache_write_duration":{"secs":1,"nanos":500000000},"cache_read_hit_duration":{"secs":0,"nanos":250000000},"compiler_write_duration":{"secs":12,"nanos":7000000}}}"#;
    let report = parse_sccache_stats(json).unwrap();
    assert_eq!(report.compile_ms, 12_007);
    assert_eq!(report.cache_read_ms, 250);
    assert_eq!(report.cache_write_ms, 1_500);
}

#[test]
fn a_stats_blob_without_durations_reports_zero_time_not_nothing() {
    let json = r#"{"cache_hits":{"counts":{"Rust":1}},"cache_misses":{"counts":{}}}"#;
    let report = parse_sccache_stats(json).unwrap();
    assert_eq!(
        (
            report.compile_ms,
            report.cache_read_ms,
            report.cache_write_ms
        ),
        (0, 0, 0)
    );
}
