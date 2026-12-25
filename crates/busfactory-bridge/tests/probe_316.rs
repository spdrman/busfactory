//! #316: the timing probe behind docs/desktop/PERF-316.md. It prints, it never judges: timing is
//! not a gate. Only calls that were there before #316, so the same file measures both sides.
//!
//!   cargo test -p busfactory-bridge --release --locked --test probe_316 -- --ignored --nocapture

mod common_316;

use std::time::Instant;

use busfactory_bridge::{Bridge, Command, Reply, Request, RowFilter, BRIDGE_SCHEMA};
use common_316::*;

fn rss_mib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let line = s.lines().find(|l| l.starts_with("VmRSS:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kib| kib / 1024)
}

/// Milliseconds and reply bytes of one request over the wire form.
fn time(bridge: &mut Bridge, command: Command) -> (f64, usize) {
    let request = serde_json::to_string(&Request {
        schema_version: BRIDGE_SCHEMA,
        command,
    })
    .unwrap();
    let t = Instant::now();
    let reply = bridge.handle_json(&request);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(reply.contains("\"status\":\"ok\""), "{reply}");
    (ms, reply.len())
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore = "timing probe, see docs/desktop/PERF-316.md"]
fn probe_316() {
    // (name, drivers, events)
    for (label, drivers, events) in [("medium", 50, 10_000), ("large", 500, 100_000)] {
        let root = tempfile::tempdir().unwrap();
        let calls = (events - 2 * drivers) / 2;
        let mut w = Writer::start(root.path(), "run-a", drivers, calls);
        let before = rss_mib();
        let mut out: Vec<(&str, f64)> = Vec::new();
        let mut largest = 0;

        let mut loads = Vec::new();
        let mut bridge = Bridge::new(root.path());
        for _ in 0..5 {
            bridge = Bridge::new(root.path());
            let t = Instant::now();
            let mut after = None;
            loop {
                let Ok(Reply::Graph { delta }) = ask(&mut bridge, graph("run-a", after)) else {
                    panic!("no graph")
                };
                after = delta.next;
                if !delta.more {
                    break;
                }
            }
            loads.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        out.push(("first_load", median(loads)));
        out.push(("held_mib", rss_mib().saturating_sub(before) as f64));

        let search = RowFilter {
            search: "driver".into(),
            ..RowFilter::default()
        };
        let failures = RowFilter {
            failures: true,
            ..RowFilter::default()
        };
        let mut once = |label: &'static str, commands: Vec<Command>| {
            let v = commands
                .into_iter()
                .map(|c| {
                    let (ms, bytes) = time(&mut bridge, c);
                    largest = largest.max(bytes);
                    ms
                })
                .collect();
            out.push((label, median(v)));
        };
        once(
            "rows_tail",
            (0..9)
                .map(|_| rows("run-a", RowFilter::default()))
                .collect(),
        );
        // A different driver each time, as picking nodes does.
        once(
            "rows_of_driver",
            (1..10).map(|i| rows("run-a", of_driver(i))).collect(),
        );
        // A different filter between, so every search starts over.
        once(
            "rows_search",
            (0..5)
                .flat_map(|_| {
                    [
                        rows("run-a", search.clone()),
                        rows("run-a", failures.clone()),
                    ]
                })
                .collect(),
        );
        once("spans", (0..9).map(|_| spans("run-a")).collect());
        once(
            "metrics_attempt",
            (0..9).map(|_| metrics("run-a", None)).collect(),
        );
        once(
            "metrics_driver",
            (1..10).map(|i| metrics("run-a", Some(i))).collect(),
        );
        let projection_free = Command::Events {
            run: "run-a".into(),
            after: None,
            limit: Some(500),
        };
        once(
            "events_500",
            (0..9).map(|_| projection_free.clone()).collect(),
        );

        // Live: one tool call appended, then what the open views ask for.
        let Ok(Reply::Graph { delta }) = ask(&mut bridge, graph("run-a", None)) else {
            panic!("no graph")
        };
        let mut cursor = delta.next;
        let mut live: [Vec<f64>; 4] = Default::default();
        for _ in 0..30 {
            w.call(1);
            live[0].push(time(&mut bridge, graph("run-a", cursor.clone())).0);
            live[1].push(time(&mut bridge, rows("run-a", RowFilter::default())).0);
            live[2].push(time(&mut bridge, spans("run-a")).0);
            live[3].push(time(&mut bridge, metrics("run-a", None)).0);
            let Ok(Reply::Graph { delta }) = ask(&mut bridge, graph("run-a", cursor)) else {
                panic!("no graph")
            };
            cursor = delta.next;
        }
        let [g, r, s, m] = live.map(median);
        out.extend([
            ("live_graph", g),
            ("live_rows", r),
            ("live_spans", s),
            ("live_metrics", m),
        ]);

        // Twenty recorded runs in the list, asked twice.
        let many = tempfile::tempdir().unwrap();
        for i in 0..20 {
            Writer::start(many.path(), &format!("run-{i:02}"), drivers.min(50), 2_000);
        }
        let mut list = Bridge::new(many.path());
        out.push(("list_20_runs_first", time(&mut list, Command::ListRuns).0));
        out.push(("list_20_runs_again", time(&mut list, Command::ListRuns).0));

        let fields: Vec<String> = out.iter().map(|(k, v)| format!("\"{k}\":{v:.2}")).collect();
        println!(
            "{{\"dataset\":\"{label}\",\"events\":{},{},\"largest_reply_bytes\":{largest}}}",
            w.events(),
            fields.join(",")
        );
    }
}
