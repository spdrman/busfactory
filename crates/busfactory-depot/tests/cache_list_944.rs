use busfactory_depot::commands::cache_lines;
use busfactory_depot_core::api::{CacheCopy, CacheKeyInfo, CacheStatus};
use busfactory_depot_core::resources::format_bytes;

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn copy(bus: &str, bytes: u64) -> CacheCopy {
    CacheCopy {
        bus: bus.into(),
        volume: format!("depot-keep-local-{bus}"),
        bytes,
        doomed: false,
        last_used_ms: 5,
    }
}

fn key(name: &str, platform: &str, last_used_ms: u64, copies: Vec<CacheCopy>) -> CacheKeyInfo {
    CacheKeyInfo {
        principal: "local".into(),
        key: name.into(),
        platform: platform.into(),
        pr: None,
        repo: None,
        state: "clean".into(),
        generation: 1,
        last_used_ms,
        busy: false,
        destroy_started_ms: None,
        copies,
    }
}

fn status(keys: Vec<CacheKeyInfo>) -> CacheStatus {
    CacheStatus {
        keys,
        leftovers: Vec::new(),
        over_budget: Vec::new(),
        idle_days: 7,
        max_bytes_per_bus: 100,
        engine_buses: None,
    }
}

fn header<'a>(lines: &'a [String], name: &str, platform: &str) -> &'a str {
    lines
        .iter()
        .find(|l| l.starts_with(name) && l.contains(platform))
        .unwrap_or_else(|| panic!("no header line for {name} on {platform} in {lines:#?}"))
}

#[test]
fn the_same_key_on_two_platforms_prints_two_lines_that_differ_944() {
    let lines = cache_lines(
        &status(vec![
            key("799-fleet", "amd64", now_ms(), Vec::new()),
            key("799-fleet", "arm64", now_ms(), Vec::new()),
        ]),
        None,
    );
    let headers: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("799-fleet"))
        .collect();
    assert_eq!(headers.len(), 2, "{lines:#?}");
    assert_ne!(headers[0], headers[1], "{lines:#?}");
    header(&lines, "799-fleet", "amd64");
    header(&lines, "799-fleet", "arm64");
}

#[test]
fn a_key_line_carries_the_total_of_its_copies_944() {
    let lines = cache_lines(
        &status(vec![key(
            "big",
            "amd64",
            now_ms(),
            vec![copy("mars", 2048), copy("nas", 1024)],
        )]),
        None,
    );
    let total = format_bytes(3072);
    assert!(
        header(&lines, "big", "amd64").contains(&total),
        "no {total} in {lines:#?}"
    );
}

#[test]
fn a_key_that_holds_nothing_says_so_944() {
    let lines = cache_lines(
        &status(vec![key("empty", "amd64", now_ms(), Vec::new())]),
        None,
    );
    assert!(
        header(&lines, "empty", "amd64").contains("no copies"),
        "{lines:#?}"
    );
}

#[test]
fn a_key_line_says_how_long_ago_it_was_used_in_days_944() {
    let lines = cache_lines(
        &status(vec![key(
            "old",
            "amd64",
            now_ms() - 3 * DAY - HOUR,
            Vec::new(),
        )]),
        None,
    );
    assert!(header(&lines, "old", "amd64").contains("3d"), "{lines:#?}");
}

#[test]
fn a_key_line_says_how_long_ago_it_was_used_in_hours_944() {
    let lines = cache_lines(
        &status(vec![key(
            "recent",
            "amd64",
            now_ms() - 5 * HOUR - 60_000,
            Vec::new(),
        )]),
        None,
    );
    assert!(
        header(&lines, "recent", "amd64").contains("5h"),
        "{lines:#?}"
    );
}
