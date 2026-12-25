//! #310: the graph as deltas after a cursor, from a run that is read once and then followed.
//! Counts and sizes only, no timing.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_bridge::{
    Bridge, Command, ErrorCode, GraphDelta, GraphNodeDto, Reply, Request, Visibility,
    BRIDGE_SCHEMA, MAX_BATCH,
};
use busfactory_trace::view::PARENT_UNAVAILABLE;
use busfactory_trace::{project, AttemptRef, EventIds, EventKind, Origin, TraceEvent};
use serde_json::json;
use uuid::Uuid;

/// A run of `drivers` drivers and `calls` tool calls. Driver `i` is delegated by driver `(i - 1) / fan`,
/// so `fan` sets the depth: `drivers` gives a flat star, 4 gives a tree several levels deep.
fn dataset(drivers: usize, calls: usize, fan: usize) -> Vec<TraceEvent> {
    let attempt = AttemptRef {
        journey_id: Uuid::from_u128(310),
        attempt_id: Uuid::from_u128(311),
        parent_attempt_id: None,
        provider_extension: "claude-code".into(),
    };
    let mut ids = EventIds::default();
    let mut out: Vec<TraceEvent> = Vec::new();
    let mut push = |kind: EventKind, f: &dyn Fn(&mut TraceEvent)| {
        let n = out.len() as u64 + 1;
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + n * 5);
        let mut e = TraceEvent::new(
            &attempt,
            ids.next(at, &[&n.to_le_bytes()]),
            kind,
            Origin::CliStream,
            busfactory_trace::Visibility::Observed,
            at,
            "deltas-310/1",
        );
        f(&mut e);
        out.push(e);
    };
    let name = |i: usize| format!("driver-{i:04}");
    push(EventKind::AttemptStarted, &|_| {});
    push(EventKind::DriverStarted, &|e| {
        e.driver_id = Some(name(0));
        e.data = json!({ "role": "lead" });
    });
    for i in 1..drivers {
        let (parent, deleg) = (name((i - 1) / fan), format!("deleg-{i:04}"));
        push(EventKind::TaskDelegated, &|e| {
            e.driver_id = Some(parent.clone());
            e.native.tool_use_id = Some(deleg.clone());
        });
        push(EventKind::DriverStarted, &|e| {
            e.driver_id = Some(name(i));
            e.parent_driver_id = Some(parent.clone());
            e.parent_tool_use_id = Some(deleg.clone());
            e.data = json!({ "role": format!("driver-{}", i % 8) });
        });
    }
    for k in 0..calls {
        let (who, id) = (name(k * 7 % drivers), format!("tool-{k:06}"));
        push(EventKind::ToolStarted, &|e| {
            e.driver_id = Some(who.clone());
            e.native.tool_use_id = Some(id.clone());
            e.data = json!({ "tool": (["Read", "Grep", "Edit", "Bash"][k % 4]) });
        });
        let end = if k % 97 == 0 {
            EventKind::ToolFailed
        } else {
            EventKind::ToolCompleted
        };
        push(end, &|e| {
            e.driver_id = Some(who.clone());
            e.native.tool_use_id = Some(id.clone());
        });
    }
    out
}

fn recorded() -> Vec<TraceEvent> {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/claude-code/traces-284/07-deleg/events.jsonl"),
    )
    .unwrap()
    .lines()
    .map(|l| serde_json::from_str(l).unwrap())
    .collect()
}

fn lines(events: &[TraceEvent]) -> String {
    events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect()
}

fn write_run(root: &Path, events: &[TraceEvent]) -> PathBuf {
    let dir = root.join("run-a");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.jsonl");
    fs::write(&path, lines(events)).unwrap();
    path
}

fn append(path: &Path, text: &str) {
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn ask(bridge: &mut Bridge, command: Command) -> Result<Reply, ErrorCode> {
    let reply = bridge.handle(&Request {
        schema_version: BRIDGE_SCHEMA,
        command,
    });
    if let Ok(r) = &reply {
        let bytes = serde_json::to_string(r).unwrap().len();
        assert!(bytes < 1_000_000, "a reply of {bytes} bytes");
    }
    reply.map_err(|e| e.code)
}

fn graph(
    bridge: &mut Bridge,
    after: Option<String>,
    limit: Option<u32>,
) -> Result<GraphDelta, ErrorCode> {
    match ask(
        bridge,
        Command::Graph {
            run: "run-a".into(),
            after,
            limit,
        },
    )? {
        Reply::Graph { delta } => Ok(delta),
        other => panic!("{other:?}"),
    }
}

/// Applies deltas the way the UI does until the graph is caught up.
fn catch_up(
    bridge: &mut Bridge,
    cursor: &mut Option<String>,
    held: &mut BTreeMap<String, GraphNodeDto>,
    limit: Option<u32>,
) -> usize {
    let mut calls = 0;
    loop {
        let d = graph(bridge, cursor.clone(), limit).unwrap();
        calls += 1;
        for n in d.nodes {
            held.insert(n.driver_id.clone(), n);
        }
        *cursor = d.next;
        if !d.more {
            return calls;
        }
    }
}

#[test]
fn following_a_run_event_by_event_ends_where_replaying_it_does_310() {
    let events = recorded();
    let root = tempfile::tempdir().unwrap();
    let path = write_run(root.path(), &events[..1]);
    let mut bridge = Bridge::new(root.path());
    let (mut cursor, mut held) = (None, BTreeMap::new());
    catch_up(&mut bridge, &mut cursor, &mut held, None);
    for e in &events[1..] {
        append(&path, &lines(std::slice::from_ref(e)));
        catch_up(&mut bridge, &mut cursor, &mut held, None);
    }
    let want = project(&events);
    assert_eq!(held.len(), want.drivers.len());
    for edge in &want.edges {
        let n = &held[&edge.child];
        assert_eq!(n.parent, edge.parent);
        assert_eq!(n.level, Some(edge.level.into()));
        assert_eq!(n.cross_checked, edge.cross_checked);
        assert_eq!(n.sources as usize, edge.sources.len());
    }
    for a in &want.drivers {
        let n = &held[&a.driver_id];
        assert_eq!((&n.role, &n.status), (&a.role, &a.status));
        let tools = want
            .tools
            .iter()
            .filter(|t| t.driver_id.as_ref() == Some(&a.driver_id));
        assert_eq!(n.tools as usize, tools.count());
        assert!(n.started_at.is_some() && n.provider.is_some());
    }
}

#[test]
fn an_append_reads_only_what_was_appended_and_sends_only_what_changed_310() {
    let all = dataset(20, 500, 4);
    let (have, rest) = all.split_at(all.len() - 2);
    let root = tempfile::tempdir().unwrap();
    let path = write_run(root.path(), have);
    let mut bridge = Bridge::new(root.path());
    let (mut cursor, mut held) = (None, BTreeMap::new());
    catch_up(&mut bridge, &mut cursor, &mut held, None);
    let first = bridge.bytes_read();
    assert_eq!(first, fs::metadata(&path).unwrap().len());

    let quiet = graph(&mut bridge, cursor.clone(), None).unwrap();
    assert!(quiet.nodes.is_empty() && !quiet.more);
    assert_eq!(quiet.next, cursor);
    assert_eq!(bridge.bytes_read(), first, "a quiet run is not read again");

    // Half a line is left for later, the rest of it completes the event.
    let text = lines(rest);
    let (half, tail) = text.split_at(20);
    append(&path, half);
    assert!(graph(&mut bridge, cursor.clone(), None)
        .unwrap()
        .nodes
        .is_empty());
    append(&path, tail);
    let d = graph(&mut bridge, cursor, None).unwrap();
    assert_eq!(d.nodes.len(), 1, "one tool call touches one driver");
    assert_eq!(bridge.bytes_read(), first + text.len() as u64);
}

#[test]
fn small_pages_converge_on_the_same_graph_310() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &dataset(30, 200, 3));
    let mut bridge = Bridge::new(root.path());
    let (mut whole, mut paged) = (BTreeMap::new(), BTreeMap::new());
    assert_eq!(catch_up(&mut bridge, &mut None, &mut whole, None), 1);
    assert!(catch_up(&mut bridge, &mut None, &mut paged, Some(7)) >= 5);
    assert_eq!(whole, paged);
}

#[test]
fn a_replaced_trace_makes_the_old_cursor_unknown_310() {
    let root = tempfile::tempdir().unwrap();
    let path = write_run(root.path(), &dataset(3, 5, 3));
    let mut bridge = Bridge::new(root.path());
    let cursor = graph(&mut bridge, None, None).unwrap().next;
    fs::remove_file(&path).unwrap();
    write_run(root.path(), &recorded()[..3]);
    assert_eq!(
        graph(&mut bridge, cursor, None).unwrap_err(),
        ErrorCode::CursorUnknown
    );
    assert!(graph(&mut bridge, None, None).is_ok());
}

#[test]
fn an_edge_lists_its_event_ids_and_an_unnamed_parent_says_unavailable_310() {
    let mut events = dataset(3, 0, 3);
    // Nothing says who delegated the last child.
    let last = events.last_mut().unwrap();
    last.parent_driver_id = None;
    last.parent_tool_use_id = None;
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &events);
    let mut bridge = Bridge::new(root.path());
    let d = graph(&mut bridge, None, None).unwrap();
    assert_eq!(d.parent_unavailable, PARENT_UNAVAILABLE);
    let node = |id: &str| d.nodes.iter().find(|n| n.driver_id == id).unwrap();
    assert_eq!(node("driver-0000").level, None);
    assert_eq!(node("driver-0001").level, Some(Visibility::Observed));
    assert_eq!(node("driver-0002").level, Some(Visibility::Unavailable));
    assert_eq!(node("driver-0002").parent, None);
    let Ok(Reply::Edge {
        edge,
        total_sources,
    }) = ask(
        &mut bridge,
        Command::Edge {
            run: "run-a".into(),
            attempt_id: node("driver-0001").attempt_id.clone(),
            child: "driver-0001".into(),
        },
    )
    else {
        panic!("no edge")
    };
    let ids: Vec<&str> = edge.sources.iter().map(|s| s.event_id.as_str()).collect();
    assert_eq!(total_sources, 2);
    assert!(
        events
            .iter()
            .filter(|e| ids.contains(&e.event_id.to_string().as_str()))
            .count()
            == 2
    );
}

#[test]
fn a_drivers_tools_come_in_pages_310() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &dataset(1, 450, 1));
    let mut bridge = Bridge::new(root.path());
    let d = graph(&mut bridge, None, None).unwrap();
    let n = &d.nodes[0];
    assert_eq!((n.tools, n.tools_failed, n.tools_open), (450, 5, 0));
    let mut seen = Vec::new();
    while seen.len() < 450 {
        let Ok(Reply::DriverTools { tools, total, .. }) = ask(
            &mut bridge,
            Command::DriverTools {
                run: "run-a".into(),
                attempt_id: n.attempt_id.clone(),
                driver_id: n.driver_id.clone(),
                offset: seen.len() as u32,
                limit: None,
            },
        ) else {
            panic!("no tools")
        };
        assert_eq!(total, 450);
        assert!(!tools.is_empty() && tools.len() <= 200);
        seen.extend(tools.into_iter().map(|t| t.tool_use_id));
    }
    assert_eq!(seen.first().map(String::as_str), Some("tool-000000"));
    assert_eq!(seen.last().map(String::as_str), Some("tool-000449"));
}

#[test]
fn medium_and_large_stay_bounded_and_are_read_once_310() {
    for (drivers, calls, fan) in [(50, 4_900, 4), (500, 49_000, 500), (500, 49_000, 4)] {
        let events = dataset(drivers, calls, fan);
        let root = tempfile::tempdir().unwrap();
        let path = write_run(root.path(), &events);
        let mut bridge = Bridge::new(root.path());
        let (mut cursor, mut held) = (None, BTreeMap::new());
        assert_eq!(catch_up(&mut bridge, &mut cursor, &mut held, None), 1);
        assert_eq!(held.len(), drivers);
        assert_eq!(
            held.values().map(|n| n.tools as usize).sum::<usize>(),
            calls
        );
        let (mut after, mut seen) = (None, 0);
        loop {
            let Ok(Reply::Events { batch }) = ask(
                &mut bridge,
                Command::Events {
                    run: "run-a".into(),
                    after,
                    limit: Some(MAX_BATCH),
                },
            ) else {
                panic!("no events")
            };
            seen += batch.events.len();
            after = batch.next;
            if !batch.more {
                break;
            }
        }
        assert_eq!(seen, events.len());
        assert_eq!(bridge.bytes_read(), fs::metadata(path).unwrap().len());
    }
}

/// Writes the webview measurement's runs (flat and nested, medium and large) under
/// `$BUSFACTORY_DATASETS`. Used by `tools/desktop/measure-310.sh`.
#[test]
#[ignore = "writes datasets for the real-webview measurement"]
fn write_measurement_datasets_310() {
    let out = PathBuf::from(std::env::var("BUSFACTORY_DATASETS").expect("BUSFACTORY_DATASETS"));
    for (name, drivers, calls, fan) in [
        ("medium-flat", 50, 4_900, 50),
        ("medium-nested", 50, 4_900, 3),
        ("large-flat", 500, 49_000, 500),
        ("large-nested", 500, 49_000, 4),
    ] {
        let dir = out.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("events.jsonl"),
            lines(&dataset(drivers, calls, fan)),
        )
        .unwrap();
    }
}
