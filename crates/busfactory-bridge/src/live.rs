//! The stateful half of the bridge (#310): a run is read once and then followed. `Bridge` keeps
//! each run's events and projection, reads only the bytes appended since the last request, and
//! answers the graph as deltas after a cursor, so no reply grows with the length of the run.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use busfactory_trace::replay::Replay;
use busfactory_trace::view::{self, millis, Recorded, RunRow, LEVELS_LEGEND, PARENT_UNAVAILABLE};
use busfactory_trace::{EventKind, Projector, TraceEvent};
use uuid::Uuid;

use crate::*;

mod diagnose;
mod page;
mod replay;

/// The most graph nodes in one delta, which keeps the reply well under 1 MB.
pub const MAX_GRAPH_NODES: u32 = 500;
/// The most tool calls in one page and the most sources in one edge.
pub const MAX_PAGE: u32 = 200;
/// The most rows or spans in one window.
pub const MAX_ROWS: u32 = 500;
/// The most runs held at once, and the most events across them. Past either, the run left longest
/// is dropped and read again if it is asked for; the run being asked for always stays.
const MAX_CACHED_RUNS: usize = 4;
pub const MAX_CACHED_EVENTS: usize = 200_000;

/// The tool calls of one driver, kept up to date as events arrive.
#[derive(Default)]
struct DriverTools {
    /// Indexes into the projection's tools, in the order they were first seen.
    calls: Vec<usize>,
    failed: u32,
    open: u32,
}

/// What one attempt's numbers need, kept up to date so asking for them reads no event (#316).
#[derive(Default)]
struct Totals {
    /// The earliest and latest of busfactory's clock, each with the index of its event.
    clock: Option<[(i64, u32); 2]>,
    tools: u32,
    failed: u32,
}

struct Run {
    dir: PathBuf,
    /// Device and inode: another file under the same name is read from the start.
    file: (u64, u64),
    /// Bytes of `events.jsonl` already applied.
    offset: u64,
    unsupported_schema: u64,
    events: Vec<TraceEvent>,
    projector: Projector,
    /// Per driver, the index in `events` of the last event that changed its node.
    changed: Vec<usize>,
    tools: HashMap<(Uuid, String), DriverTools>,
    /// Per tool, the driver and outcome it is counted under.
    counted: Vec<Option<(String, busfactory_trace::ToolOutcome)>>,
    /// Per driver, the indexes of its events in `events`.
    by_driver: HashMap<(Uuid, String), Vec<u32>>,
    attempts: HashMap<Uuid, Totals>,
    /// Per tool, whether its attempt's totals count it as failed.
    failed_tools: Vec<bool>,
    /// Events the queries have looked at.
    scanned: u64,
    /// When this run was last asked for, on the bridge's counter.
    used: u64,
    /// The last event list filter and the events that match it, extended as the run grows.
    matched: Option<page::Matched>,
    /// The waterfall's row order, rebuilt when the run grows or something folds.
    waterfall: Option<page::Waterfall>,
    /// Snapshots to seek a recorded replay from, built when one is first asked for.
    replay: Replay,
}

impl Run {
    fn new(dir: PathBuf, file: (u64, u64)) -> Self {
        Self {
            dir,
            file,
            offset: 0,
            unsupported_schema: 0,
            events: Vec::new(),
            projector: Projector::default(),
            changed: Vec::new(),
            tools: HashMap::new(),
            counted: Vec::new(),
            by_driver: HashMap::new(),
            attempts: HashMap::new(),
            failed_tools: Vec::new(),
            scanned: 0,
            used: 0,
            matched: None,
            waterfall: None,
            replay: Replay::default(),
        }
    }

    fn push(&mut self, mut e: TraceEvent) {
        let at = self.events.len();
        e.position = at as u64 + 1;
        let touched = self.projector.push(&e);
        let p = self.projector.so_far();
        if let Some(driver) = &e.driver_id {
            let key = (e.attempt_id, driver.clone());
            self.by_driver.entry(key).or_default().push(at as u32);
        }
        let totals = self.attempts.entry(e.attempt_id).or_default();
        if let Some(ms) = millis(&e.observed_at) {
            let now = (ms, at as u32);
            let [first, last] = totals.clock.get_or_insert([now, now]);
            *first = (*first).min(now);
            *last = (*last).max(now);
        }
        if let Some(i) = touched.tool {
            // A new tool is always the last one, and its attempt is this event's.
            if i == self.failed_tools.len() {
                self.failed_tools.push(false);
                totals.tools += 1;
            }
            if !self.failed_tools[i] && p.tools[i].outcome == busfactory_trace::ToolOutcome::Failed
            {
                self.failed_tools[i] = true;
                totals.failed += 1;
            }
        }
        self.changed.resize(p.drivers.len(), at);
        for i in touched.drivers {
            self.changed[i] = at;
        }
        if let Some(i) = touched.tool {
            use busfactory_trace::ToolOutcome::{Failed, Unknown};
            let t = &p.tools[i];
            self.counted.resize(p.tools.len(), None);
            let now = t.driver_id.clone().map(|a| (a, t.outcome));
            if self.counted[i] != now {
                if let Some((driver, outcome)) = self.counted[i].take() {
                    let c = self.tools.entry((t.attempt_id, driver)).or_default();
                    c.failed -= u32::from(outcome == Failed);
                    c.open -= u32::from(outcome == Unknown);
                    c.calls.retain(|x| *x != i);
                }
                if let Some((driver, outcome)) = &now {
                    let c = self
                        .tools
                        .entry((t.attempt_id, driver.clone()))
                        .or_default();
                    c.failed += u32::from(*outcome == Failed);
                    c.open += u32::from(*outcome == Unknown);
                    // Indexes only grow with time, so this keeps the order they were first seen.
                    let slot = c.calls.partition_point(|x| *x < i);
                    c.calls.insert(slot, i);
                    if let Some(a) = self.projector.driver_index(t.attempt_id, driver) {
                        self.changed[a] = at;
                    }
                }
                self.counted[i] = now;
            }
        }
        self.events.push(e);
    }

    /// Driver `i` of `projector`, with its tool calls as (all, failed, never ended).
    fn node(&self, projector: &Projector, i: usize, tools: (u32, u32, u32)) -> GraphNodeDto {
        let a = &projector.so_far().drivers[i];
        let edge = projector.edge(i);
        let event = |position: u64| &self.events[position as usize - 1];
        let first = a.evidence.first().map(|ev| event(ev.position));
        let ended = a
            .evidence
            .iter()
            .map(|ev| event(ev.position))
            .find(|e| e.kind == EventKind::DriverStopped);
        GraphNodeDto {
            attempt_id: a.attempt_id.to_string(),
            driver_id: clean(&a.driver_id, TEXT),
            provider: first
                .map(|e| clean(&e.provider_extension, TEXT))
                .filter(|p| !p.is_empty()),
            role: a.role.as_deref().map(|r| clean(r, TEXT)),
            status: a.status.as_deref().map(|s| clean(s, TEXT)),
            started_at: first.map(|e| clean(&e.observed_at, TEXT)),
            ended_at: ended.map(|e| clean(&e.observed_at, TEXT)),
            parent: edge
                .as_ref()
                .and_then(|e| e.parent.as_deref())
                .map(|p| clean(p, TEXT)),
            via_tool_use_id: edge
                .as_ref()
                .and_then(|e| e.via_tool_use_id.as_deref())
                .map(|v| clean(v, TEXT)),
            level: edge.as_ref().map(|e| e.level.into()),
            cross_checked: edge.as_ref().is_some_and(|e| e.cross_checked),
            sources: edge.as_ref().map_or(0, |e| e.sources.len() as u32),
            tools: tools.0,
            tools_failed: tools.1,
            tools_open: tools.2,
        }
    }

    fn graph(
        &self,
        run: &str,
        after: Option<&str>,
        limit: Option<u32>,
    ) -> Result<GraphDelta, BridgeError> {
        let start = cursor_index(run, &self.events, after)?;
        let mut changed: Vec<(usize, usize)> = self
            .changed
            .iter()
            .enumerate()
            .filter(|(_, at)| **at >= start)
            .map(|(i, at)| (*at, i))
            .collect();
        changed.sort_unstable();
        let n = limit.unwrap_or(MAX_GRAPH_NODES).clamp(1, MAX_GRAPH_NODES) as usize;
        let mut end = n.min(changed.len());
        // One event can change several nodes: they travel together, or the cursor would skip some.
        while end > 0 && end < changed.len() && changed[end].0 == changed[end - 1].0 {
            end += 1;
        }
        let more = end < changed.len();
        let next = if more {
            self.events.get(changed[end - 1].0)
        } else {
            self.events.last()
        };
        let p = self.projector.so_far();
        Ok(GraphDelta {
            schema_version: BRIDGE_SCHEMA,
            run: run.to_owned(),
            after: after.map(str::to_owned),
            next: next.map(|e| e.event_id.to_string()),
            more,
            journey_id: self.events.first().map(|e| e.journey_id.to_string()),
            events: self.events.len() as u32,
            drivers: p.drivers.len() as u32,
            tools: p.tools.len() as u32,
            gaps: p.gaps.len() as u32,
            attempts: p
                .attempts
                .iter()
                .map(|a| AttemptDto {
                    attempt_id: a.attempt_id.to_string(),
                    status: a.status.map(wire),
                    requires_reconciliation: a.requires_reconciliation,
                })
                .collect(),
            nodes: changed[..end]
                .iter()
                .map(|(_, i)| {
                    let a = &p.drivers[*i];
                    let t = self.tools.get(&(a.attempt_id, a.driver_id.clone()));
                    let counts = t.map_or((0, 0, 0), |t| (t.calls.len() as u32, t.failed, t.open));
                    self.node(&self.projector, *i, counts)
                })
                .collect(),
            levels: LEVELS_LEGEND.into(),
            parent_unavailable: PARENT_UNAVAILABLE.into(),
        })
    }

    fn driver(&self, run: &str, attempt_id: &str, driver_id: &str) -> Result<usize, BridgeError> {
        attempt_id
            .parse()
            .ok()
            .and_then(|a| {
                // The webview sends back the cleaned id it was given. `clean` cuts at TEXT characters,
                // so two raw ids with the same first TEXT characters read as one and the first one
                // wins. Only the person's own traces can do that.
                self.projector.driver_index(a, driver_id).or_else(|| {
                    self.projector
                        .so_far()
                        .drivers
                        .iter()
                        .position(|x| x.attempt_id == a && clean(&x.driver_id, TEXT) == driver_id)
                })
            })
            .ok_or_else(|| {
                err(
                    ErrorCode::BadRequest,
                    format!("{run} has no such driver: reload the graph"),
                )
            })
    }
}

/// The runs under one root, read once and then followed.
pub struct Bridge {
    root: PathBuf,
    runs: HashMap<String, Run>,
    /// The run list's rows, each with the file it was read from.
    listed: HashMap<String, (Stamp, RunRow)>,
    bytes_read: u64,
    asked: u64,
}

/// A trace file as the run list saw it: identity, length and modification time.
type Stamp = ((u64, u64), u64, Option<SystemTime>);

#[cfg(unix)]
fn identity(m: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

#[cfg(not(unix))]
fn identity(_: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

impl Bridge {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            runs: HashMap::new(),
            listed: HashMap::new(),
            bytes_read: 0,
            asked: 0,
        }
    }

    /// Bytes of trace read from disk so far. It grows by what was appended, never by the length
    /// of the run, which is what the tests count.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Events held in memory across the cached runs.
    pub fn events_held(&self) -> usize {
        self.runs.values().map(|r| r.events.len()).sum()
    }

    /// Events the row and number queries have looked at, over the runs held now.
    pub fn events_scanned(&self) -> u64 {
        self.runs.values().map(|r| r.scanned).sum()
    }

    /// Every run under the root. A trace is read again only when its file changed.
    fn list(&mut self) -> Vec<RunRow> {
        let mut had = std::mem::take(&mut self.listed);
        view::fleet_by(&self.root, |name| {
            let stamp = fs::symlink_metadata(self.root.join(name).join("events.jsonl"))
                .map(|m| (identity(&m), m.len(), m.modified().ok()))
                .unwrap_or_default();
            let row = match had.remove(name) {
                Some((s, row)) if s == stamp => row,
                _ => {
                    self.bytes_read += stamp.1;
                    view::run_row(&self.root, name)
                }
            };
            self.listed.insert(name.to_owned(), (stamp, row.clone()));
            row
        })
    }

    /// The run, caught up with its file.
    fn follow(&mut self, name: &str) -> Result<&mut Run, BridgeError> {
        let io = |e: std::io::Error| err(ErrorCode::Io, format!("{name}: {e}"));
        let cached = self.runs.remove(name);
        let dir = match &cached {
            Some(r) => r.dir.clone(),
            None => resolve(&self.root, name)?,
        };
        let meta = fs::symlink_metadata(dir.join("events.jsonl")).map_err(io)?;
        let file = identity(&meta);
        let mut run = cached
            .filter(|r| r.file == file && r.offset <= meta.len())
            .unwrap_or_else(|| Run::new(dir.clone(), file));
        if run.offset < meta.len() {
            let (mut rec, mut offset) = Recorded::load_from(&dir, run.offset).map_err(io)?;
            self.bytes_read += offset - run.offset;
            // An id that sorts before what is already applied means the order changed: start over.
            let out_of_order = matches!(
                (run.events.last(), rec.events.first()),
                (Some(have), Some(new)) if new.event_id <= have.event_id
            );
            if out_of_order {
                run = Run::new(dir.clone(), file);
                (rec, offset) = Recorded::load_from(&dir, 0).map_err(io)?;
                self.bytes_read += offset;
            }
            run.offset = offset;
            run.unsupported_schema += rec.report.unsupported_schema;
            for e in rec.events {
                run.push(e);
            }
        }
        if run.events.is_empty() && run.unsupported_schema > 0 {
            return Err(unsupported(name, run.unsupported_schema));
        }
        self.asked += 1;
        run.used = self.asked;
        // Room for this one: the runs left longest go first.
        while self.runs.len() >= MAX_CACHED_RUNS
            || self.events_held() + run.events.len() > MAX_CACHED_EVENTS
        {
            let Some(oldest) = self
                .runs
                .iter()
                .min_by_key(|(_, r)| r.used)
                .map(|(n, _)| n.clone())
            else {
                break;
            };
            self.runs.remove(&oldest);
        }
        Ok(self.runs.entry(name.to_owned()).or_insert(run))
    }

    /// Answers one request from the runs under the root.
    pub fn handle(&mut self, req: &Request) -> Result<Reply, BridgeError> {
        check_schema(req)?;
        match &req.command {
            Command::ListRuns => Ok(Reply::Runs {
                runs: runs(&self.list()),
            }),
            Command::Projection { run } => {
                let r = self.follow(run)?;
                Ok(Reply::Projection {
                    projection: projection(run, &r.events),
                })
            }
            Command::Events { run, after, limit } => {
                let r = self.follow(run)?;
                Ok(Reply::Events {
                    batch: events_after(run, &r.events, after.as_deref(), *limit)?,
                })
            }
            Command::Graph { run, after, limit } => {
                let r = self.follow(run)?;
                Ok(Reply::Graph {
                    delta: r.graph(run, after.as_deref(), *limit)?,
                })
            }
            Command::DriverTools {
                run,
                attempt_id,
                driver_id,
                offset,
                limit,
            } => {
                let r = self.follow(run)?;
                let i = r.driver(run, attempt_id, driver_id)?;
                let a = &r.projector.so_far().drivers[i];
                let calls = r
                    .tools
                    .get(&(a.attempt_id, a.driver_id.clone()))
                    .map_or(&[][..], |t| &t.calls);
                let n = limit.unwrap_or(MAX_PAGE).clamp(1, MAX_PAGE) as usize;
                let all = &r.projector.so_far().tools;
                Ok(Reply::DriverTools {
                    driver_id: driver_id.clone(),
                    offset: *offset,
                    total: calls.len() as u32,
                    tools: calls
                        .iter()
                        .skip(*offset as usize)
                        .take(n)
                        .map(|i| (&all[*i]).into())
                        .collect(),
                })
            }
            Command::Edge {
                run,
                attempt_id,
                child,
            } => {
                let r = self.follow(run)?;
                let i = r.driver(run, attempt_id, child)?;
                let e = r
                    .projector
                    .edge(i)
                    .ok_or_else(|| err(ErrorCode::BadRequest, "the lead has no delegation edge"))?;
                let total = e.sources.len() as u32;
                let mut edge = EdgeDto::from(&e);
                edge.sources.truncate(MAX_PAGE as usize);
                Ok(Reply::Edge {
                    edge,
                    total_sources: total,
                })
            }
            Command::Rows {
                run,
                filter,
                offset,
                limit,
            } => Ok(self.follow(run)?.rows(filter, *offset, *limit)),
            Command::Spans {
                run,
                collapsed,
                offset,
                limit,
                reveal,
            } => Ok(self
                .follow(run)?
                .spans(collapsed, *offset, *limit, reveal.as_deref())),
            Command::Metrics {
                run,
                attempt_id,
                driver_id,
            } => {
                let r = self.follow(run)?;
                r.metrics(run, attempt_id, driver_id.as_deref())
            }
            Command::Transcript {
                run,
                event_id,
                offset,
                limit,
            } => {
                let r = self.follow(run)?;
                r.transcript(run, event_id, *offset, *limit)
            }
            Command::Replay { run, at, speed } => Ok(self.follow(run)?.replay(run, *at, *speed)),
            Command::Compare { a, b } => Ok(Reply::Compare {
                comparison: crate::compare::compare(&self.root, a, b)?,
            }),
            Command::Diagnose { run } => Ok(self.follow(run)?.diagnose(run)),
        }
    }

    /// The run's directory and what its `artifact_created` event `event_id` names, for the host to
    /// resolve and check. Neither goes to the webview.
    pub fn artifact(
        &mut self,
        run: &str,
        event_id: &str,
    ) -> Result<(PathBuf, Option<String>, Option<String>), BridgeError> {
        let r = self.follow(run)?;
        let e = r.event(run, event_id)?;
        if e.kind != EventKind::ArtifactCreated {
            return Err(err(
                ErrorCode::BadRequest,
                format!("event {event_id} of {run} is not an artifact"),
            ));
        }
        let name = e.data["name"].as_str().map(str::to_owned);
        let kept = e.payload_ref.clone();
        Ok((r.dir.clone(), name, kept))
    }

    /// `handle` for the wire: parses a request, answers it, and turns any failure (including a
    /// request that does not parse, such as an unknown command) into a `Response::Error`.
    pub fn handle_json(&mut self, request: &str) -> String {
        let res = serde_json::from_str::<Request>(request)
            .map_err(|e| err(ErrorCode::BadRequest, format!("not a bridge request: {e}")))
            .and_then(|r| self.handle(&r));
        let out = match res {
            Ok(reply) => Response::Ok { reply },
            Err(error) => Response::Error { error },
        };
        serde_json::to_string(&out).unwrap_or_default()
    }
}
