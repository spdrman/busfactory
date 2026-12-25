//! #316: a long run and many runs stay cheap. Counts only, never timing: bytes read, events looked
//! at, events held and reply sizes.

mod common_316;

use std::fs;

use busfactory_bridge::{Bridge, Command, Reply, RowFilter, MAX_CACHED_EVENTS, MAX_ROWS};
use common_316::*;

fn len(w: &Writer) -> u64 {
    fs::metadata(&w.path).unwrap().len()
}

/// Events the bridge looked at to answer `command`.
fn looked_at(bridge: &mut Bridge, command: Command) -> (u64, Reply) {
    let before = bridge.events_scanned();
    let reply = ask(bridge, command).unwrap();
    (bridge.events_scanned() - before, reply)
}

#[test]
fn a_run_in_use_stays_cached_while_others_are_opened_316() {
    let root = tempfile::tempdir().unwrap();
    let runs: Vec<Writer> = (0..6)
        .map(|i| Writer::start(root.path(), &format!("run-{i}"), 3, 5))
        .collect();
    let mut bridge = Bridge::new(root.path());
    let open = |bridge: &mut Bridge, i: usize| {
        let before = bridge.bytes_read();
        ask(bridge, graph(&format!("run-{i}"), None)).unwrap();
        bridge.bytes_read() - before
    };
    for (i, run) in runs.iter().enumerate().take(4) {
        assert_eq!(open(&mut bridge, i), len(run));
    }
    // Run 0 is looked at again, so run 1 is now the one left longest.
    assert_eq!(open(&mut bridge, 0), 0);
    assert_eq!(open(&mut bridge, 4), len(&runs[4]));
    assert_eq!(open(&mut bridge, 0), 0, "the run in use was thrown away");
    assert_eq!(open(&mut bridge, 2), 0);
    assert_eq!(
        open(&mut bridge, 1),
        len(&runs[1]),
        "the cache has no bound"
    );
}

#[test]
fn the_events_held_have_a_ceiling_316() {
    let root = tempfile::tempdir().unwrap();
    let each = MAX_CACHED_EVENTS * 2 / 5;
    for i in 0..3 {
        Writer::start(root.path(), &format!("run-{i}"), 2, each / 2);
    }
    let mut bridge = Bridge::new(root.path());
    for i in 0..3 {
        ask(&mut bridge, graph(&format!("run-{i}"), None)).unwrap();
        assert!(
            bridge.events_held() <= MAX_CACHED_EVENTS,
            "{} events held",
            bridge.events_held()
        );
        assert!(bridge.events_held() >= each, "the open run is held");
    }
}

#[test]
fn one_drivers_rows_and_numbers_look_only_at_its_events_316() {
    let root = tempfile::tempdir().unwrap();
    let mut w = Writer::start(root.path(), "run-a", 100, 5_000);
    let mut bridge = Bridge::new(root.path());
    ask(&mut bridge, graph("run-a", None)).unwrap();

    let (seen, reply) = looked_at(&mut bridge, rows("run-a", of_driver(3)));
    let Reply::Rows { matched, .. } = reply else {
        panic!("no rows")
    };
    // Its start, its delegations to its own children, and two events a call.
    assert!((100..200).contains(&matched), "{matched}");
    assert_eq!(seen, u64::from(matched));

    let (seen, reply) = looked_at(&mut bridge, metrics("run-a", Some(3)));
    let Reply::Metrics { metrics: m } = reply else {
        panic!("no metrics")
    };
    assert_eq!(m.tools, 50);
    assert!(seen <= u64::from(matched), "{seen}");

    // The whole attempt's numbers are kept as events arrive, not counted again on each ask.
    let (seen, reply) = looked_at(&mut bridge, metrics("run-a", None));
    let Reply::Metrics { metrics: m } = reply else {
        panic!("no metrics")
    };
    assert_eq!((m.tools, m.tools_failed), (5_000, 52));
    assert!(m.duration.starts_with("50.9"), "{}", m.duration);
    assert_eq!(seen, 0);

    // Appends: the filtered list reads only what is new to it.
    ask(&mut bridge, rows("run-a", of_driver(0))).unwrap();
    w.call(100);
    let (seen, _) = looked_at(&mut bridge, rows("run-a", of_driver(0)));
    assert_eq!(seen, 2, "one of the hundred new calls is the lead's");
    let (_, reply) = looked_at(&mut bridge, metrics("run-a", None));
    let Reply::Metrics { metrics: m } = reply else {
        panic!("no metrics")
    };
    assert_eq!(m.tools, 5_100);
}

#[test]
fn a_filter_over_the_whole_run_still_finds_the_same_rows_316() {
    let root = tempfile::tempdir().unwrap();
    Writer::start(root.path(), "run-a", 10, 500);
    let mut bridge = Bridge::new(root.path());
    let mut count = |f: RowFilter| {
        let Ok(Reply::Rows { matched, .. }) = ask(&mut bridge, rows("run-a", f)) else {
            panic!("no rows")
        };
        matched
    };
    let by = |search: &str| RowFilter {
        search: search.into(),
        ..RowFilter::default()
    };
    assert_eq!(count(by("tool=Read")), 125);
    assert_eq!(count(by("DRIVER-0003")), 101);
    assert_eq!(count(by("tool-000007")), 2);
    assert_eq!(count(by("tool_failed")), 6);
    assert_eq!(
        count(RowFilter {
            kind: Some("task_delegated".into()),
            attempt_id: Some(ATTEMPT.to_string()),
            ..RowFilter::default()
        }),
        9
    );
    assert_eq!(
        count(RowFilter {
            kind: Some("no_such_kind".into()),
            ..RowFilter::default()
        }),
        0
    );
}

#[test]
fn the_run_list_reads_a_run_again_only_when_it_changed_316() {
    let root = tempfile::tempdir().unwrap();
    let mut runs: Vec<Writer> = (0..3)
        .map(|i| Writer::start(root.path(), &format!("run-{i}"), 3, 10))
        .collect();
    let mut bridge = Bridge::new(root.path());
    let list = |bridge: &mut Bridge| {
        let before = bridge.bytes_read();
        let Ok(Reply::Runs { runs }) = ask(bridge, Command::ListRuns) else {
            panic!("no runs")
        };
        (bridge.bytes_read() - before, runs)
    };
    let (read, first) = list(&mut bridge);
    assert_eq!(read, runs.iter().map(len).sum::<u64>());
    assert_eq!(list(&mut bridge), (0, first));
    runs[1].call(1);
    let (read, after) = list(&mut bridge);
    assert_eq!(read, len(&runs[1]));
    assert_eq!(
        after.iter().find(|r| r.id == "run-1").map(|r| r.tools),
        Some(11)
    );
    fs::remove_dir_all(root.path().join("run-2")).unwrap();
    assert_eq!(list(&mut bridge).1.len(), 2);
}

#[test]
fn opening_a_large_run_never_needs_the_whole_history_316() {
    let root = tempfile::tempdir().unwrap();
    Writer::start(root.path(), "run-a", 500, 49_500);
    let mut bridge = Bridge::new(root.path());
    for command in [
        graph("run-a", None),
        rows("run-a", RowFilter::default()),
        spans("run-a"),
        metrics("run-a", None),
    ] {
        let reply = ask(&mut bridge, command).unwrap();
        let items = match &reply {
            Reply::Graph { delta } => delta.nodes.len(),
            Reply::Rows { rows, .. } => rows.len(),
            Reply::Spans { spans, .. } => spans.len(),
            _ => 0,
        };
        assert!(items <= MAX_ROWS as usize);
        assert!(serde_json::to_vec(&reply).unwrap().len() < 1 << 20);
    }
}
