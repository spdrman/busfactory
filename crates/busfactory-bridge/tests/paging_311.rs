//! #311: the event list, the waterfall, the numbers and the transcripts, each in bounded windows.
//! Counts, sizes and text only, no timing.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_bridge::{
    Bridge, Command, ErrorCode, MetricsDto, Reply, Request, RowDto, RowFilter, SpanDto, SpanKind,
    TranscriptDto, BRIDGE_SCHEMA, MAX_ROWS,
};
use busfactory_trace::view::NOT_REPORTED;
use busfactory_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent};
use serde_json::json;
use uuid::Uuid;

const ATTEMPT: Uuid = Uuid::from_u128(311);

type Edit<'a> = (EventKind, Box<dyn Fn(&mut TraceEvent) + 'a>);

fn events(from: Vec<Edit>) -> Vec<TraceEvent> {
    let attempt = AttemptRef {
        journey_id: Uuid::from_u128(310),
        attempt_id: ATTEMPT,
        parent_attempt_id: None,
        provider_extension: "claude-code".into(),
    };
    let mut ids = EventIds::default();
    from.into_iter()
        .enumerate()
        .map(|(n, (kind, f))| {
            let at =
                SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + n as u64 * 100);
            let mut e = TraceEvent::new(
                &attempt,
                ids.next(at, &[&n.to_le_bytes()]),
                kind,
                Origin::CliStream,
                busfactory_trace::Visibility::Observed,
                at,
                "paging-311/1",
            );
            f(&mut e);
            e
        })
        .collect()
}

fn on<'a>(
    driver: &'a str,
    tool: &'a str,
    data: serde_json::Value,
) -> Box<dyn Fn(&mut TraceEvent) + 'a> {
    Box::new(move |e| {
        e.driver_id = (!driver.is_empty()).then(|| driver.to_owned());
        e.native.tool_use_id = (!tool.is_empty()).then(|| tool.to_owned());
        e.data = data.clone();
    })
}

fn child<'a>(driver: &'a str, parent: &'a str, via: &'a str) -> Box<dyn Fn(&mut TraceEvent) + 'a> {
    Box::new(move |e| {
        e.driver_id = Some(driver.to_owned());
        e.parent_driver_id = Some(parent.to_owned());
        e.parent_tool_use_id = Some(via.to_owned());
        e.data = json!({ "role": driver });
    })
}

/// A lead, a child with a failing tool and a reported number, and a second child with none.
fn small() -> Vec<TraceEvent> {
    events(vec![
        (EventKind::AttemptStarted, on("", "", json!({}))),
        (
            EventKind::DriverStarted,
            on("lead", "", json!({ "role": "lead" })),
        ),
        (
            EventKind::TaskDelegated,
            on("lead", "d1", json!({ "tool": "Agent" })),
        ),
        (EventKind::DriverStarted, child("reader", "lead", "d1")),
        (
            EventKind::ToolStarted,
            on("reader", "t1", json!({ "tool": "Read" })),
        ),
        (
            EventKind::ToolFailed,
            on("reader", "t1", json!({ "reason": "permission_denied" })),
        ),
        (
            EventKind::UsageReported,
            on(
                "reader",
                "",
                json!({ "scope": "driver", "metrics": [
                { "name": "total_tokens", "value": 2315.0, "unit": "tokens", "quality": "reported", "source": "task_notification.usage" }
            ] }),
            ),
        ),
        (
            EventKind::DriverStopped,
            on("reader", "", json!({ "status": "completed" })),
        ),
        (
            EventKind::ToolStarted,
            on("lead", "d2", json!({ "tool": "Agent" })),
        ),
        (EventKind::DriverStarted, child("writer", "lead", "d2")),
        (
            EventKind::ToolStarted,
            on("writer", "t2", json!({ "tool": "Edit" })),
        ),
        (
            EventKind::ArtifactCreated,
            on("writer", "", json!({ "name": "report.md" })),
        ),
    ])
}

fn lines(events: &[TraceEvent]) -> String {
    events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect()
}

fn write_run(root: &Path, events: &[TraceEvent]) -> PathBuf {
    let dir = root.join("run-a");
    fs::create_dir_all(dir.join("objects")).unwrap();
    fs::write(dir.join("events.jsonl"), lines(events)).unwrap();
    dir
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

fn rows(
    bridge: &mut Bridge,
    filter: RowFilter,
    offset: Option<u32>,
    limit: Option<u32>,
) -> (u32, u32, u32, Vec<RowDto>) {
    let run = "run-a".into();
    match ask(
        bridge,
        Command::Rows {
            run,
            filter,
            offset,
            limit,
        },
    )
    .unwrap()
    {
        Reply::Rows {
            total,
            matched,
            offset,
            rows,
        } => (total, matched, offset, rows),
        other => panic!("{other:?}"),
    }
}

fn spans(
    bridge: &mut Bridge,
    collapsed: &[&str],
    offset: u32,
    limit: Option<u32>,
    reveal: Option<String>,
) -> (u32, Option<u32>, Vec<SpanDto>) {
    let command = Command::Spans {
        run: "run-a".into(),
        collapsed: collapsed.iter().map(|a| format!("{ATTEMPT}/{a}")).collect(),
        offset,
        limit,
        reveal: reveal.map(|a| format!("{ATTEMPT}/{a}")),
    };
    match ask(bridge, command).unwrap() {
        Reply::Spans {
            total,
            reveal,
            spans,
            ..
        } => (total, reveal, spans),
        other => panic!("{other:?}"),
    }
}

fn metrics(bridge: &mut Bridge, driver: Option<&str>) -> MetricsDto {
    let command = Command::Metrics {
        run: "run-a".into(),
        attempt_id: ATTEMPT.to_string(),
        driver_id: driver.map(str::to_owned),
    };
    match ask(bridge, command).unwrap() {
        Reply::Metrics { metrics } => metrics,
        other => panic!("{other:?}"),
    }
}

fn transcript(bridge: &mut Bridge, event_id: Uuid, offset: u32) -> TranscriptDto {
    let command = Command::Transcript {
        run: "run-a".into(),
        event_id: event_id.to_string(),
        offset,
        limit: None,
    };
    match ask(bridge, command).unwrap() {
        Reply::Transcript { transcript } => transcript,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_long_run_is_listed_in_windows_in_id_order_311() {
    let long = events(
        (0..3000)
            .map(|i| {
                let driver = if i % 3 == 0 { "a" } else { "b" };
                (EventKind::MessageChunk, on(driver, "", json!({})))
            })
            .collect(),
    );
    let root = tempfile::tempdir().unwrap();
    let dir = write_run(root.path(), &long[..2999]);
    let mut bridge = Bridge::new(root.path());

    let (total, matched, offset, got) =
        rows(&mut bridge, RowFilter::default(), Some(10), Some(100_000));
    assert_eq!(
        (total, matched, offset, got.len()),
        (2999, 2999, 10, MAX_ROWS as usize)
    );
    assert_eq!(got[0].event.event_id, long[10].event_id.to_string());
    assert!(got
        .windows(2)
        .all(|w| w[0].event.event_id < w[1].event.event_id));

    let (_, _, offset, got) = rows(&mut bridge, RowFilter::default(), None, Some(50));
    assert_eq!((offset, got.len()), (2949, 50));

    let only_a = RowFilter {
        driver_id: Some("a".into()),
        ..RowFilter::default()
    };
    let (_, matched, _, got) = rows(&mut bridge, only_a.clone(), Some(0), Some(20));
    assert_eq!(matched, 1000);
    assert!(got
        .iter()
        .all(|r| r.event.driver_id.as_deref() == Some("a")));

    // An append extends the matches without reading the run again.
    let read = bridge.bytes_read();
    let more = lines(&long[2999..]);
    fs::OpenOptions::new()
        .append(true)
        .open(dir.join("events.jsonl"))
        .unwrap()
        .write_all(more.as_bytes())
        .unwrap();
    let (total, matched, ..) = rows(&mut bridge, only_a, Some(0), Some(1));
    assert_eq!((total, matched), (3000, 1000));
    assert_eq!(bridge.bytes_read() - read, more.len() as u64);

    let (_, _, offset, got) = rows(&mut bridge, RowFilter::default(), Some(9999), None);
    assert_eq!((offset, got.len()), (3000, 0));
}

#[test]
fn search_kind_and_failures_narrow_the_list_311() {
    let events = small();
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &events);
    let mut bridge = Bridge::new(root.path());
    let mut matched = |f: RowFilter| {
        rows(&mut bridge, f, Some(0), None)
            .3
            .into_iter()
            .map(|r| r.event.event_id)
            .collect::<Vec<_>>()
    };
    let ids = |at: &[usize]| {
        at.iter()
            .map(|i| events[*i].event_id.to_string())
            .collect::<Vec<_>>()
    };
    let f = RowFilter::default;
    assert_eq!(
        matched(RowFilter {
            search: "PERMISSION".into(),
            ..f()
        }),
        ids(&[5])
    );
    assert_eq!(
        matched(RowFilter {
            search: events[7].event_id.to_string(),
            ..f()
        }),
        ids(&[7])
    );
    assert_eq!(
        matched(RowFilter {
            kind: Some("task_delegated".into()),
            ..f()
        }),
        ids(&[2])
    );
    assert_eq!(
        matched(RowFilter {
            failures: true,
            ..f()
        }),
        ids(&[5])
    );
    assert_eq!(
        matched(RowFilter {
            tool_use_id: Some("t1".into()),
            ..f()
        }),
        ids(&[4, 5])
    );
    let artifact = rows(
        &mut bridge,
        RowFilter {
            kind: Some("artifact_created".into()),
            ..f()
        },
        Some(0),
        None,
    )
    .3;
    assert_eq!(artifact[0].artifact.as_deref(), Some("report.md"));
}

#[test]
fn the_waterfall_is_the_driver_tree_with_its_tools_and_transfers_311() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &small());
    let mut bridge = Bridge::new(root.path());
    let (total, _, got) = spans(&mut bridge, &[], 0, None, None);
    let shape: Vec<(SpanKind, u32, &str)> = got
        .iter()
        .map(|s| (s.kind, s.depth, s.label.as_str()))
        .collect();
    use SpanKind::{Driver, DriverHandoff, Tool};
    assert_eq!(
        shape,
        [
            (Driver, 0, "lead"),
            (DriverHandoff, 1, "driver_handoff to reader"),
            (Driver, 1, "reader"),
            (Tool, 2, "Read"),
            (DriverHandoff, 1, "Agent"),
            (Driver, 1, "writer"),
            (Tool, 2, "Edit"),
        ]
    );
    assert_eq!(total, 7);
    // The reader: started 300 ms in, stopped 700 ms in, and one of its tools failed.
    assert_eq!(
        (got[2].start_ms, got[2].end_ms, got[2].duration.as_str()),
        (Some(300), Some(700), "0.400 s")
    );
    assert!(got[2].failed && got[3].failed);
    assert_eq!(
        (got[6].end_ms, got[6].duration.as_str()),
        (None, "not ended")
    );

    let (total, reveal, got) = spans(&mut bridge, &["lead"], 0, None, Some("writer".into()));
    assert_eq!(
        (total, reveal, got[0].collapsed, got[0].children),
        (1, None, true, 4)
    );
    let (_, reveal, window) = spans(&mut bridge, &[], 4, Some(2), Some("writer".into()));
    assert_eq!(
        (reveal, window.len(), window[1].label.as_str()),
        (Some(5), 2, "writer")
    );
}

#[test]
fn missing_numbers_say_the_stored_label_and_are_never_filled_in_311() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), &small());
    let mut bridge = Bridge::new(root.path());
    let reader = metrics(&mut bridge, Some("reader"));
    let text = |m: &MetricsDto, name: &str| {
        m.usage
            .iter()
            .find(|x| x.name == name)
            .map(|x| x.text.clone())
    };
    assert_eq!(
        text(&reader, "total_tokens").as_deref(),
        Some("2315 tokens")
    );
    assert_eq!(text(&reader, "cost").as_deref(), Some(NOT_REPORTED));
    assert_eq!(NOT_REPORTED, "not reported (unknown)");
    assert_eq!(reader.retries, NOT_REPORTED);
    assert_eq!((reader.tools, reader.tools_failed), (1, 1));
    assert_eq!(reader.status.as_deref(), Some("completed"));
    assert!(reader.duration.contains("derived from busfactory's clock"));

    let writer = metrics(&mut bridge, Some("writer"));
    assert_eq!(text(&writer, "tokens").as_deref(), Some(NOT_REPORTED));
    assert_eq!(text(&writer, "cost").as_deref(), Some(NOT_REPORTED));
    let run = metrics(&mut bridge, None);
    assert_eq!((run.tools, run.status), (3, None));
}

#[test]
fn a_transcript_is_redacted_in_rust_wrapped_paged_and_has_no_private_reasoning_311() {
    let key = format!("sk-ant-{}", "a1B2".repeat(8));
    let object = format!("local://objects/{}.json", "ab".repeat(32));
    let mut run = small();
    run[4].payload_ref = Some(object);
    let root = tempfile::tempdir().unwrap();
    let dir = write_run(root.path(), &run);
    let body = json!({
        "message": { "content": [
            { "type": "thinking", "thinking": "private plan", "signature": "SIG==" },
            { "type": "text", "text": format!("the key is {key} \u{1b}[31mred") },
            { "type": "text", "text": "x".repeat(1200) },
        ]},
        "list": (0..500).collect::<Vec<u32>>(),
    });
    // Written around the store on purpose: the view redacts whatever it finds.
    fs::write(
        dir.join("objects")
            .join(format!("{}.json", "ab".repeat(32))),
        body.to_string(),
    )
    .unwrap();
    let mut bridge = Bridge::new(root.path());

    let first = transcript(&mut bridge, run[4].event_id, 0);
    assert_eq!(first.lines.len(), 200);
    assert!(first.total_lines > 500);
    assert_eq!(first.origin, "cli_stream");
    let mut all = first.lines.join("\n");
    let mut offset = 200;
    while offset < first.total_lines {
        let next = transcript(&mut bridge, run[4].event_id, offset);
        all += &next.lines.join("\n");
        offset += next.lines.len() as u32;
    }
    assert!(all.contains("[redacted:pattern:anthropic-key]"));
    assert!(all.contains("private model reasoning is not displayed"));
    for hidden in [key.as_str(), "private plan", "SIG==", "\u{1b}"] {
        assert!(!all.contains(hidden), "{hidden:?} crossed the bridge");
    }
    assert!(all.lines().all(|l| l.chars().count() <= 520));

    let none = transcript(&mut bridge, run[0].event_id, 0);
    assert_eq!(none.total_lines, 0);
    assert!(none.note.unwrap().contains("no payload was kept"));
    let command = Command::Transcript {
        run: "run-a".into(),
        event_id: "../../etc".into(),
        offset: 0,
        limit: None,
    };
    assert_eq!(ask(&mut bridge, command), Err(ErrorCode::BadRequest));
}
