use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::{cache_lines, dropped_line, run_with};
use busfactory_depot_core::api::{CacheCopy, CacheDropped, CacheKeyInfo, CacheStatus};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use clap::Parser;

fn status() -> CacheStatus {
    CacheStatus {
        keys: vec![CacheKeyInfo {
            principal: "local".into(),
            key: "pr-42".into(),
            platform: "arm64".into(),
            pr: Some(42),
            repo: Some("acme/widgets".into()),
            state: "dirty".into(),
            generation: 3,
            last_used_ms: 5,
            busy: true,
            destroy_started_ms: None,
            copies: vec![CacheCopy {
                bus: "mars".into(),
                volume: "depot-keep-local-0123456789ab".into(),
                bytes: 2048,
                doomed: false,
                last_used_ms: 5,
            }],
        }],
        leftovers: Vec::new(),
        over_budget: Vec::new(),
        idle_days: 7,
        max_bytes_per_bus: 100,
        engine_buses: None,
    }
}

fn run(fake: &FakeClient, args: &[&str]) -> u8 {
    let cli = DepotCli::try_parse_from(["depot"].into_iter().chain(args.iter().copied()))
        .unwrap_or_else(|e| panic!("{e}"));
    let action: Action = cli.action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(
            action,
            &DepotConfig::default(),
            fake,
            false,
            Path::new(sessions.path()),
        ))
}

#[test]
fn the_lines_name_the_key_pull_request_state_generation_and_each_copy_697() {
    let lines = cache_lines(&status(), None).join("\n");
    assert!(
        lines.contains("pr-42") && lines.contains("PR #42") && lines.contains("dirty"),
        "{lines}"
    );
    assert!(
        lines.contains("generation 3") && lines.contains("busy"),
        "{lines}"
    );
    assert!(
        lines.contains("mars") && lines.contains("depot-keep-local-0123456789ab"),
        "{lines}"
    );
}

#[test]
fn a_drop_still_waiting_on_a_bus_says_destroying_and_not_freed_697() {
    let mut done = CacheDropped {
        keys: vec!["pr-42".into()],
        volumes: 1,
        bytes: 2048,
        passengers_cancelled: 0,
        destroying: vec!["pr-42".into()],
        skipped: Vec::new(),
    };
    let waiting = dropped_line(&done);
    assert!(
        waiting.contains("destroying pr-42") && !waiting.contains("freed"),
        "{waiting}"
    );
    assert!(waiting.contains("cache list"), "{waiting}");
    done.destroying.clear();
    let finished = dropped_line(&done);
    assert!(
        finished.starts_with("dropped pr-42") && finished.contains("freed"),
        "{finished}"
    );
}

#[test]
fn an_empty_fleet_says_so_697() {
    let empty = CacheStatus {
        keys: Vec::new(),
        ..status()
    };
    assert_eq!(cache_lines(&empty, None), ["no cache keys"]);
}

#[test]
fn cache_list_and_status_succeed_and_status_of_a_stranger_is_not_found_697() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_eq!(run(&fake, &["cache", "list"]), 0);
    assert_eq!(run(&fake, &["cache", "status", "pr-42"]), 0);
    assert_ne!(run(&fake, &["cache", "status", "pr-99"]), 0);
}

#[test]
fn cache_drop_sends_the_key_or_the_pull_request_and_the_reason_697() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_eq!(
        run(&fake, &["cache", "drop", "pr-42", "--reason", "merged"]),
        0
    );
    assert_eq!(
        run(
            &fake,
            &["cache", "drop", "--pr", "42", "--repo", "acme/widgets"]
        ),
        0
    );
    let sent = fake.dropped();
    assert_eq!(sent[0].key.as_deref(), Some("pr-42"));
    assert_eq!(sent[0].reason.as_deref(), Some("merged"));
    assert_eq!(
        (sent[1].key.clone(), sent[1].pr, sent[1].repo.as_deref()),
        (None, Some(42), Some("acme/widgets"))
    );
    assert_eq!(sent[1].reason.as_deref(), Some("by hand"));
}

#[test]
fn dropping_a_key_nobody_holds_fails_697() {
    let fake = FakeClient::default();
    assert_ne!(run(&fake, &["cache", "drop", "pr-1"]), 0);
    assert!(fake.dropped().is_empty());
}

#[test]
fn cache_drop_older_than_names_no_key_and_carries_the_age_principal_and_platform_945() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_eq!(
        run(
            &fake,
            &[
                "cache",
                "drop",
                "--older-than",
                "7d",
                "--principal",
                "local",
                "--platform",
                "arm64"
            ]
        ),
        0
    );
    let sent = serde_json::to_value(&fake.dropped()[0]).unwrap();
    assert_eq!(sent["older_than_seconds"], 7 * 86_400);
    assert_eq!(sent["principal"], "local");
    assert_eq!(sent["platform"], "arm64");
    assert!(sent.get("key").is_none(), "{sent}");
}

#[test]
fn a_dry_run_never_reaches_the_endpoint_that_deletes_945() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_eq!(run(&fake, &["cache", "drop", "pr-42", "--dry-run"]), 0);
    assert_eq!(
        run(
            &fake,
            &["cache", "drop", "--older-than", "12h", "--dry-run"]
        ),
        0
    );
    assert!(fake.dropped().is_empty(), "{:?}", fake.dropped());
}

#[test]
fn an_age_without_a_unit_is_refused_945() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_ne!(run(&fake, &["cache", "drop", "--older-than", "14"]), 0);
    assert_ne!(run(&fake, &["cache", "drop", "--older-than", "soon"]), 0);
    assert!(fake.dropped().is_empty(), "{:?}", fake.dropped());
}

#[test]
fn the_filters_of_a_bulk_drop_cannot_be_combined_with_one_key_945() {
    let refused = |args: &[&str]| {
        DepotCli::try_parse_from(
            ["depot", "cache", "drop"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .is_err()
    };
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_ne!(
        run(&fake, &["cache", "drop", "pr-42", "--platform", "arm64"]),
        0
    );
    assert_ne!(
        run(&fake, &["cache", "drop", "pr-42", "--principal", "local"]),
        0
    );
    assert!(fake.dropped().is_empty(), "{:?}", fake.dropped());
    assert!(refused(&["pr-42", "--older-than", "7d"]));
    assert!(refused(&["--platform", "arm64"]));
    assert!(refused(&["--dry-run", "--forget-bus", "mars"]));
}

#[test]
fn a_bulk_drop_that_skipped_keys_says_which_and_why_945() {
    let done: CacheDropped = serde_json::from_value(serde_json::json!({
        "keys": ["b"],
        "volumes": 1,
        "bytes": 10,
        "skipped": ["a: could not remove v on mars: no engine"]
    }))
    .unwrap();
    let line = dropped_line(&done);
    assert!(
        line.contains("skipped") && line.contains("a: could not remove"),
        "{line}"
    );
}

#[test]
fn cache_drop_can_forget_a_bus_697() {
    let fake = FakeClient::default();
    fake.set_cache(status());
    assert_eq!(
        run(&fake, &["cache", "drop", "--forget-bus", "mars", "pr-42"]),
        0
    );
    assert_eq!(fake.dropped()[0].forget_bus.as_deref(), Some("mars"));
}
