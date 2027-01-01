use busfactory_depot::cli::{CacheSort, DepotCli};
use busfactory_depot::commands::cache_lines;
use busfactory_depot_core::api::{CacheCopy, CacheKeyInfo, CacheStatus};
use clap::Parser;

fn key(name: &str, last_used_ms: u64, bytes: u64) -> CacheKeyInfo {
    CacheKeyInfo {
        principal: "local".into(),
        key: name.into(),
        platform: "amd64".into(),
        pr: None,
        repo: None,
        state: "clean".into(),
        generation: 1,
        last_used_ms,
        busy: false,
        destroy_started_ms: None,
        copies: vec![CacheCopy {
            bus: "mars".into(),
            volume: format!("depot-keep-local-{name}"),
            bytes,
            doomed: false,
            last_used_ms,
        }],
    }
}

fn status() -> CacheStatus {
    CacheStatus {
        keys: vec![
            key("mid", 2_000_000_000_000, 2000),
            key("small-old", 1_000_000_000_000, 10),
            key("big-new", 3_000_000_000_000, 9000),
        ],
        leftovers: Vec::new(),
        over_budget: Vec::new(),
        idle_days: 7,
        max_bytes_per_bus: 1 << 30,
        engine_buses: None,
    }
}

fn order(sort: Option<CacheSort>) -> Vec<String> {
    cache_lines(&status(), sort)
        .iter()
        .filter(|l| !l.starts_with(' '))
        .map(|l| l.split_whitespace().next().unwrap().to_string())
        .collect()
}

#[test]
fn sorting_by_size_puts_the_biggest_key_first_944() {
    assert_eq!(
        order(Some(CacheSort::Size)),
        ["big-new", "mid", "small-old"]
    );
}

#[test]
fn sorting_by_age_puts_the_longest_unused_key_first_944() {
    assert_eq!(order(Some(CacheSort::Age)), ["small-old", "mid", "big-new"]);
}

#[test]
fn without_a_sort_the_listing_keeps_the_order_it_came_in_944() {
    assert_eq!(order(None), ["mid", "small-old", "big-new"]);
}

#[test]
fn cache_list_takes_sort_size_and_sort_age_and_nothing_else_944() {
    for sort in ["size", "age"] {
        DepotCli::try_parse_from(["depot", "cache", "list", "--sort", sort])
            .unwrap_or_else(|e| panic!("--sort {sort} does not parse: {e}"));
    }
    DepotCli::try_parse_from(["depot", "cache", "list", "--sort", "name"])
        .expect_err("--sort name must be refused");
}
