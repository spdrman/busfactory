//! The runs the #316 tests and the timing probe share: the same shape as the datasets of #308 and
//! #310 (a lead, a tree of subagents, tool calls spread over them), at any size.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_bridge::{Bridge, BridgeError, Command, Reply, Request, RowFilter, BRIDGE_SCHEMA};
use busfactory_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
use serde_json::json;
use uuid::Uuid;

pub const ATTEMPT: Uuid = Uuid::from_u128(317);

pub fn name(i: usize) -> String {
    format!("driver-{i:04}")
}

/// A run being written: `start` gives a lead and `drivers - 1` subagents, `call` one tool call.
pub struct Writer {
    ids: EventIds,
    n: u64,
    calls: usize,
    drivers: usize,
    pub path: PathBuf,
}

impl Writer {
    fn line(&mut self, kind: EventKind, f: impl FnOnce(&mut TraceEvent)) -> String {
        self.n += 1;
        let attempt = AttemptRef {
            journey_id: Uuid::from_u128(316),
            attempt_id: ATTEMPT,
            parent_attempt_id: None,
            provider_extension: "claude-code".into(),
        };
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + self.n * 5);
        let mut e = TraceEvent::new(
            &attempt,
            self.ids.next(at, &[&self.n.to_le_bytes()]),
            kind,
            Origin::CliStream,
            Visibility::Observed,
            at,
            "scale-316/1",
        );
        f(&mut e);
        let mut line = serde_json::to_string(&e).unwrap();
        line.push('\n');
        line
    }

    fn calls_text(&mut self, calls: usize) -> String {
        let mut text = String::new();
        for _ in 0..calls {
            let k = self.calls;
            self.calls += 1;
            let (who, id) = (name(k * 7 % self.drivers), format!("tool-{k:06}"));
            text += &self.line(EventKind::ToolStarted, |e| {
                e.driver_id = Some(who.clone());
                e.native.tool_use_id = Some(id.clone());
                e.data = json!({ "tool": (["Read", "Grep", "Edit", "Bash"][k % 4]) });
            });
            let kind = if k % 97 == 0 {
                EventKind::ToolFailed
            } else {
                EventKind::ToolCompleted
            };
            text += &self.line(kind, |e| {
                e.driver_id = Some(who);
                e.native.tool_use_id = Some(id);
            });
        }
        text
    }

    pub fn start(root: &Path, run: &str, drivers: usize, calls: usize) -> Self {
        let dir = root.join(run);
        fs::create_dir_all(&dir).unwrap();
        let mut w = Writer {
            ids: EventIds::default(),
            n: 0,
            calls: 0,
            drivers,
            path: dir.join("events.jsonl"),
        };
        let mut text = w.line(EventKind::AttemptStarted, |_| {});
        text += &w.line(EventKind::DriverStarted, |e| {
            e.driver_id = Some(name(0));
            e.data = json!({ "role": "lead" });
        });
        for i in 1..drivers {
            let (parent, deleg) = (name((i - 1) / 4), format!("deleg-{i:04}"));
            text += &w.line(EventKind::TaskDelegated, |e| {
                e.driver_id = Some(parent.clone());
                e.native.tool_use_id = Some(deleg.clone());
            });
            text += &w.line(EventKind::DriverStarted, |e| {
                e.driver_id = Some(name(i));
                e.parent_driver_id = Some(parent);
                e.parent_tool_use_id = Some(deleg);
                e.data = json!({ "role": format!("driver-{}", i % 8) });
            });
        }
        text += &w.calls_text(calls);
        fs::write(&w.path, text).unwrap();
        w
    }

    pub fn events(&self) -> u64 {
        self.n
    }

    /// Appends `calls` more tool calls, two events each.
    pub fn call(&mut self, calls: usize) {
        let text = self.calls_text(calls);
        fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
}

pub fn ask(bridge: &mut Bridge, command: Command) -> Result<Reply, BridgeError> {
    bridge.handle(&Request {
        schema_version: BRIDGE_SCHEMA,
        command,
    })
}

pub fn graph(run: &str, after: Option<String>) -> Command {
    Command::Graph {
        run: run.into(),
        after,
        limit: None,
    }
}

pub fn rows(run: &str, filter: RowFilter) -> Command {
    Command::Rows {
        run: run.into(),
        filter,
        offset: None,
        limit: Some(200),
    }
}

pub fn of_driver(i: usize) -> RowFilter {
    RowFilter {
        attempt_id: Some(ATTEMPT.to_string()),
        driver_id: Some(name(i)),
        ..RowFilter::default()
    }
}

pub fn spans(run: &str) -> Command {
    Command::Spans {
        run: run.into(),
        collapsed: Vec::new(),
        offset: 0,
        limit: Some(200),
        reveal: None,
    }
}

pub fn metrics(run: &str, driver: Option<usize>) -> Command {
    Command::Metrics {
        run: run.into(),
        attempt_id: ATTEMPT.to_string(),
        driver_id: driver.map(name),
    }
}
