//! #314: the replay and compare commands of the bridge. A comparison says when a number is missing
//! instead of showing a zero, and replaying writes nothing.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_bridge::{
    Bridge, Command, CompareRowDto, ComparisonDto, ReplayDto, Reply, Request, BRIDGE_SCHEMA,
};
use busfactory_trace::{project, AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
use serde_json::{json, Value};
use uuid::Uuid;

/// Writes a run: a lead, its tool calls (the last one failing), and a usage report when `cost`.
fn write_run(root: &Path, name: &str, tools: usize, cost: Option<f64>) -> Vec<TraceEvent> {
    let attempt = AttemptRef {
        workflow_run_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        parent_attempt_id: None,
        provider_extension: "org.busfactory.test".into(),
    };
    let mut ids = EventIds::default();
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let mut plan: Vec<(EventKind, Option<String>, Value)> = vec![
        (EventKind::AttemptStarted, None, json!({})),
        (EventKind::AgentStarted, None, json!({ "role": "lead" })),
    ];
    for i in 0..tools {
        let id = Some(format!("t{i}"));
        plan.push((
            EventKind::ToolStarted,
            id.clone(),
            json!({ "tool": "Read" }),
        ));
        let end = if i + 1 == tools {
            EventKind::ToolFailed
        } else {
            EventKind::ToolCompleted
        };
        plan.push((end, id, json!({})));
    }
    if let Some(cost) = cost {
        plan.push((
            EventKind::UsageReported,
            None,
            json!({ "scope": "attempt", "metrics": [{
                "name": "cost_usd", "value": cost, "unit": "usd",
                "quality": "reported", "source": "test"
            }] }),
        ));
    }
    plan.push((
        EventKind::AttemptCompleted,
        None,
        json!({ "status": "completed" }),
    ));
    let events: Vec<TraceEvent> = plan
        .into_iter()
        .enumerate()
        .map(|(i, (kind, tool, data))| {
            let at = t0 + Duration::from_secs(i as u64);
            let mut e = TraceEvent::new(
                &attempt,
                ids.next(at, &[name.as_bytes(), &i.to_le_bytes()]),
                kind,
                Origin::CliStream,
                Visibility::Observed,
                at,
                "test/1",
            );
            e.position = i as u64 + 1;
            e.agent_id = Some("lead".into());
            e.native.tool_use_id = tool;
            e.data = data;
            e
        })
        .collect();
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    let lines: String = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect();
    fs::write(dir.join("events.jsonl"), lines).unwrap();
    events
}

fn ask(bridge: &mut Bridge, command: Command) -> Reply {
    bridge
        .handle(&Request {
            schema_version: BRIDGE_SCHEMA,
            command,
        })
        .unwrap()
}

fn compare(bridge: &mut Bridge, a: &str, b: &str) -> ComparisonDto {
    match ask(
        bridge,
        Command::Compare {
            a: a.into(),
            b: b.into(),
        },
    ) {
        Reply::Compare { comparison } => comparison,
        other => panic!("{other:?}"),
    }
}

fn replay(bridge: &mut Bridge, run: &str, at: Option<u32>) -> ReplayDto {
    match ask(
        bridge,
        Command::Replay {
            run: run.into(),
            at,
            speed: Some(1),
        },
    ) {
        Reply::Replay { replay } => *replay,
        other => panic!("{other:?}"),
    }
}

fn find<'a>(c: &'a ComparisonDto, section: &str, name: &str) -> &'a CompareRowDto {
    c.sections
        .iter()
        .find(|s| s.title == section)
        .unwrap()
        .rows
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no {name} in {section}"))
}

#[test]
fn a_missing_number_is_not_a_zero_314() {
    let root = tempfile::tempdir().unwrap();
    // `a` reported a cost of nothing; `b` reported no cost at all.
    write_run(root.path(), "a", 2, Some(0.0));
    write_run(root.path(), "b", 5, None);
    let mut bridge = Bridge::new(root.path());
    let c = compare(&mut bridge, "a", "b");

    let cost = find(&c, "Duration, tokens and cost", "cost_usd");
    assert!(
        !cost.a.missing && cost.a.text.starts_with("0 usd"),
        "{cost:?}"
    );
    let b = cost.b.as_ref().unwrap();
    assert!(b.missing && b.text.starts_with("unknown"), "{b:?}");
    assert!(cost.change.as_ref().unwrap().missing, "{cost:?}");

    // A count of zero from a whole trace is a number.
    let inferred = find(&c, "Graph topology", "inferred edges");
    assert!(
        !inferred.a.missing && inferred.a.text == "0",
        "{inferred:?}"
    );
    let calls = find(&c, "Tools", "tool calls");
    assert_eq!(
        (
            calls.a.text.as_str(),
            calls.b.as_ref().unwrap().text.as_str(),
            calls.change.as_ref().unwrap().text.as_str()
        ),
        ("2", "5", "+3")
    );
    assert_eq!(find(&c, "Tools", "failed").a.text, "1");
    assert_eq!(find(&c, "Outcome", "state").a.text, "completed");
    assert_eq!(
        find(&c, "Duration, tokens and cost", "latency_ms")
            .change
            .as_ref()
            .unwrap()
            .text,
        "+5000"
    );
    assert!(find(&c, "Provenance", "workflow_version").a.missing);
    assert!(find(&c, "Environment", "model").a.missing);
    assert!(
        c.verdict.starts_with("comparability unknown"),
        "{}",
        c.verdict
    );
    assert!(c.caveats.is_empty());

    // A torn tail makes the counts partial, and the change says so.
    let path = root.path().join("b/events.jsonl");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"torn");
    fs::write(&path, bytes).unwrap();
    let c = compare(&mut bridge, "a", "b");
    assert_eq!(c.caveats.len(), 1, "{:?}", c.caveats);
    assert!(
        find(&c, "Tools", "tool calls")
            .change
            .as_ref()
            .unwrap()
            .missing
    );
}

/// Every file under the runs with its bytes.
fn files(root: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for run in fs::read_dir(root).unwrap() {
        for f in fs::read_dir(run.unwrap().path()).unwrap() {
            let p = f.unwrap().path();
            out.insert(p.clone(), fs::read(p).unwrap());
        }
    }
    out
}

#[test]
fn a_replayed_cursor_matches_the_recorded_projection_and_writes_nothing_314() {
    let root = tempfile::tempdir().unwrap();
    let events = write_run(root.path(), "a", 600, None);
    let before = files(root.path());
    let mut bridge = Bridge::new(root.path());
    for cursor in [0, 1, 3, 600, 1001, events.len()] {
        let r = replay(&mut bridge, "a", Some(cursor as u32));
        let p = project(&events[..cursor]);
        assert_eq!((r.cursor, r.total), (cursor as u32, events.len() as u32));
        assert_eq!(r.graph.agents as usize, p.agents.len(), "cursor {cursor}");
        assert_eq!(r.graph.tools as usize, p.tools.len(), "cursor {cursor}");
        if let Some(n) = r.graph.nodes.first() {
            assert_eq!(n.tools as usize, p.tools.len(), "cursor {cursor}");
        }
        assert_eq!(r.rows.len(), cursor.min(100));
        assert_eq!(
            r.rows.last().map(|x| x.event.event_id.clone()),
            events[..cursor].last().map(|e| e.event_id.to_string())
        );
        assert_eq!(r.next_cursor.is_none(), cursor == events.len());
    }
    let end = replay(&mut bridge, "a", None);
    assert_eq!(end.cursor, end.total);
    assert!(end.note.contains("runs no model and no tool"));
    assert!(end
        .provenance
        .iter()
        .all(|row| row.a.missing && row.b.is_none()));
    assert_eq!(files(root.path()), before);
}
