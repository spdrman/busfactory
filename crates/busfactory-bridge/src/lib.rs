//! The typed bridge between the Rust core and the React UI (B1.3, #306).
//!
//! The UI never reads the event store and never runs anything: it sends a `Request` (one of a closed
//! set of read-only `Command`s) and gets back a `Reply` built from the `busfactory-trace` projections, the
//! same ones the TUI renders (#284), not a second set. Events carry the trace's own `Visibility`
//! (observed, correlated, inferred, unavailable), so an inferred edge is never shown as a fact.
//!
//! Order is the uuid v7 event id (#319). A subscriber holds a cursor (the last event id it applied);
//! every batch says which cursor it continues from, so a dropped batch shows up as a gap and the
//! subscriber asks again from its cursor and gets exactly the missing events, in order. A cursor the
//! trace no longer has means the subscriber must reload the projection. `position` is display only.
//!
//! The wire types derive `ts_rs::TS`; the generated TypeScript is checked in under `bindings/` and
//! `tests/contract.rs` fails when it drifts from the Rust.
#![forbid(unsafe_code)]

mod compare;
pub mod controls;
pub mod designer;
mod live;
pub use live::{Bridge, MAX_CACHED_EVENTS, MAX_GRAPH_NODES, MAX_PAGE, MAX_ROWS};

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, TrySendError};

use busfactory_trace::view::{self, clean, Recorded};
use busfactory_trace::{project, Evidence, TraceEvent, SCHEMA_VERSION as TRACE_SCHEMA};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// The version of the DTOs in this crate. A request or batch with another version is refused.
pub const BRIDGE_SCHEMA: u32 = 1;
/// The most events in one batch, whatever the caller asks for.
pub const MAX_BATCH: u32 = 500;
const DEFAULT_BATCH: u32 = 200;
/// Longest piece of trace text sent to the UI. Every string a trace chose goes through `clean`.
const TEXT: usize = 160;

/// The wire name of an enum value (`tool_started`, `cli_stream`, ...).
fn wire(v: impl Serialize) -> String {
    match serde_json::to_value(v) {
        Ok(Value::String(s)) => s,
        _ => "?".into(),
    }
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Observed,
    Correlated,
    Inferred,
    Unavailable,
}

impl From<busfactory_trace::Visibility> for Visibility {
    fn from(v: busfactory_trace::Visibility) -> Self {
        match v {
            busfactory_trace::Visibility::Observed => Self::Observed,
            busfactory_trace::Visibility::Correlated => Self::Correlated,
            busfactory_trace::Visibility::Inferred => Self::Inferred,
            busfactory_trace::Visibility::Unavailable => Self::Unavailable,
        }
    }
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    Completed,
    Failed,
    /// Started and never finished in the trace.
    Unknown,
}

impl From<busfactory_trace::ToolOutcome> for ToolOutcome {
    fn from(v: busfactory_trace::ToolOutcome) -> Self {
        match v {
            busfactory_trace::ToolOutcome::Completed => Self::Completed,
            busfactory_trace::ToolOutcome::Failed => Self::Failed,
            busfactory_trace::ToolOutcome::Unknown => Self::Unknown,
        }
    }
}

/// One source event behind a node or an edge.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct EvidenceDto {
    pub event_id: String,
    pub visibility: Visibility,
    pub origin: String,
}

impl From<&Evidence> for EvidenceDto {
    fn from(e: &Evidence) -> Self {
        Self {
            event_id: e.event_id.to_string(),
            visibility: e.visibility.into(),
            origin: wire(e.origin),
        }
    }
}

impl From<&busfactory_trace::ToolNode> for ToolCallDto {
    fn from(t: &busfactory_trace::ToolNode) -> Self {
        Self {
            attempt_id: t.attempt_id.to_string(),
            tool_use_id: clean(&t.tool_use_id, TEXT),
            driver_id: t.driver_id.as_deref().map(|a| clean(a, TEXT)),
            name: t.name.as_deref().map(|n| clean(n, TEXT)),
            outcome: t.outcome.into(),
            evidence: t.evidence.iter().map(Into::into).collect(),
        }
    }
}

impl From<&busfactory_trace::Edge> for EdgeDto {
    fn from(e: &busfactory_trace::Edge) -> Self {
        Self {
            attempt_id: e.attempt_id.to_string(),
            parent: e.parent.as_deref().map(|p| clean(p, TEXT)),
            child: clean(&e.child, TEXT),
            via_tool_use_id: e.via_tool_use_id.as_deref().map(|v| clean(v, TEXT)),
            level: e.level.into(),
            cross_checked: e.cross_checked,
            sources: e.sources.iter().map(Into::into).collect(),
        }
    }
}

/// One event of a run. Metadata only: no list carries a payload or tool input. The one way kept
/// text crosses is `Command::Transcript`, a redacted page of one event's payload (#311).
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct EventDto {
    /// A uuid v7 and the ordering key.
    pub event_id: String,
    /// 1-based rank in the run, for display ("event 12 of 400"). Never an ordering key.
    #[ts(type = "number")]
    pub position: u64,
    pub observed_at: String,
    pub occurred_at: Option<String>,
    /// The trace's `EventKind` wire name, for example `tool_started`.
    pub kind: String,
    /// The trace's `Origin` wire name, for example `cli_stream`.
    pub origin: String,
    pub visibility: Visibility,
    pub attempt_id: String,
    pub driver_id: Option<String>,
    pub parent_driver_id: Option<String>,
    pub parent_tool_use_id: Option<String>,
    pub tool_use_id: Option<String>,
    /// The event this one confirms, when it is a second channel reporting the same fact.
    pub corroborates: Option<String>,
}

impl From<&TraceEvent> for EventDto {
    fn from(e: &TraceEvent) -> Self {
        Self {
            event_id: e.event_id.to_string(),
            position: e.position,
            observed_at: clean(&e.observed_at, TEXT),
            occurred_at: e.occurred_at.as_deref().map(|t| clean(t, TEXT)),
            kind: wire(e.kind),
            origin: wire(e.origin),
            visibility: e.visibility.into(),
            attempt_id: e.attempt_id.to_string(),
            driver_id: e.driver_id.as_deref().map(|a| clean(a, TEXT)),
            parent_driver_id: e.parent_driver_id.as_deref().map(|a| clean(a, TEXT)),
            parent_tool_use_id: e.parent_tool_use_id.as_deref().map(|t| clean(t, TEXT)),
            tool_use_id: e.native.tool_use_id.as_deref().map(|t| clean(t, TEXT)),
            corroborates: e.corroborates.map(|c| c.to_string()),
        }
    }
}

/// One row of the run list.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct RunDto {
    pub id: String,
    /// The fleet's `RunState` wire name: `completed`, `failed`, `open`, ...
    pub state: String,
    pub provider: Option<String>,
    pub last_seen: Option<String>,
    pub events: u32,
    pub attempts: u32,
    pub drivers: u32,
    pub tools: u32,
    /// Delegation edges by level, in the order observed, correlated, inferred, unavailable.
    pub edges: [u32; 4],
    pub gaps: u32,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct DriverDto {
    pub attempt_id: String,
    pub driver_id: String,
    pub role: Option<String>,
    pub status: Option<String>,
    pub evidence: Vec<EvidenceDto>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct ToolCallDto {
    pub attempt_id: String,
    pub tool_use_id: String,
    pub driver_id: Option<String>,
    pub name: Option<String>,
    pub outcome: ToolOutcome,
    pub evidence: Vec<EvidenceDto>,
}

/// A delegation edge. `level` is the strongest evidence behind it; an `inferred` edge is a labelled
/// heuristic and the UI must say so.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct EdgeDto {
    pub attempt_id: String,
    pub parent: Option<String>,
    pub child: String,
    pub via_tool_use_id: Option<String>,
    pub level: Visibility,
    pub cross_checked: bool,
    pub sources: Vec<EvidenceDto>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct GapDto {
    #[ts(type = "number")]
    pub position: u64,
    pub attempt_id: String,
    pub reason: String,
}

/// The materialized read model of one run: runs, drivers, tool calls and their relationships. `head`
/// is the cursor to subscribe from after loading it.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct ProjectionDto {
    pub schema_version: u32,
    pub run: String,
    pub head: Option<String>,
    pub drivers: Vec<DriverDto>,
    pub tools: Vec<ToolCallDto>,
    pub edges: Vec<EdgeDto>,
    pub gaps: Vec<GapDto>,
}

/// A bounded slice of a run's events. `after` is the cursor it continues from (`None`: the start of
/// the run) and `next` the cursor after its last event, so a subscriber can tell a gap from a quiet
/// run without counting.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct EventBatch {
    pub schema_version: u32,
    pub run: String,
    pub after: Option<String>,
    pub events: Vec<EventDto>,
    pub next: Option<String>,
    /// More events were already in the run when this batch was cut.
    pub more: bool,
}

/// An attempt's state, as the graph header shows it.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct AttemptDto {
    pub attempt_id: String,
    /// The trace's `AttemptStatus` wire name; `None` while no end is recorded.
    pub status: Option<String>,
    pub requires_reconciliation: bool,
}

/// One driver of the graph with the delegation edge into it and its tool calls counted, not listed.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct GraphNodeDto {
    pub attempt_id: String,
    pub driver_id: String,
    pub provider: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
    /// busfactory's clock at the driver's first event, and at its stop when one was recorded.
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub parent: Option<String>,
    pub via_tool_use_id: Option<String>,
    /// The edge's evidence level; `None` for the lead, which has no edge.
    pub level: Option<Visibility>,
    pub cross_checked: bool,
    /// How many events back the edge. `Command::Edge` lists them.
    pub sources: u32,
    pub tools: u32,
    pub tools_failed: u32,
    /// Started and never finished in the trace.
    pub tools_open: u32,
}

/// What changed in a run's graph after the cursor `after`. Apply `nodes` by (attempt, driver) over
/// what is held and take `next` as the new cursor; `more` says another delta is waiting.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct GraphDelta {
    pub schema_version: u32,
    pub run: String,
    pub after: Option<String>,
    pub next: Option<String>,
    pub more: bool,
    pub journey_id: Option<String>,
    pub events: u32,
    pub drivers: u32,
    pub tools: u32,
    /// Gaps the trace reported. Edges of level `unavailable` are gaps too and show as edges.
    pub gaps: u32,
    pub attempts: Vec<AttemptDto>,
    pub nodes: Vec<GraphNodeDto>,
    /// The evidence levels in words, and what to say of a child nothing names a parent for: the
    /// TUI's own text.
    pub levels: String,
    pub parent_unavailable: String,
}

/// Which events of a run to list. Every field that is set has to match.
#[derive(Serialize, Deserialize, TS, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct RowFilter {
    /// With `driver_id`, one driver's events.
    pub attempt_id: Option<String>,
    pub driver_id: Option<String>,
    pub tool_use_id: Option<String>,
    /// The trace's `EventKind` wire name.
    pub kind: Option<String>,
    pub level: Option<Visibility>,
    /// Only failed tools and attempts, gaps and warnings.
    pub failures: bool,
    /// Case-insensitive, over the ids, kind, origin and note of an event.
    pub search: String,
}

/// One row of the event list.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct RowDto {
    pub event: EventDto,
    /// What the event says, from its metadata, redacted.
    pub note: String,
    pub failed: bool,
    /// The artifact's name, on an `artifact_created` event. The file itself never crosses.
    pub artifact: Option<String>,
    /// The run kept a payload for this event.
    pub has_transcript: bool,
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpanKind {
    Driver,
    Tool,
    /// A delegation: the moment (or the tool call) that started a child.
    DriverHandoff,
}

/// One bar of the waterfall. Times are milliseconds on busfactory's clock after the run's first event.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct SpanDto {
    pub kind: SpanKind,
    pub attempt_id: String,
    pub driver_id: Option<String>,
    pub tool_use_id: Option<String>,
    /// The first event behind this bar.
    pub event_id: Option<String>,
    pub depth: u32,
    pub label: String,
    pub status: String,
    pub failed: bool,
    pub start_ms: Option<u32>,
    /// `None` while no end is recorded.
    pub end_ms: Option<u32>,
    pub duration: String,
    pub children: u32,
    pub collapsed: bool,
}

/// A number with how good it is. `text` is the stored label, so a missing one reads the same here
/// and in the TUI.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct MetricDto {
    pub name: String,
    pub text: String,
    pub quality: Option<String>,
    pub source: Option<String>,
}

/// The numbers of one driver, or of an attempt.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct MetricsDto {
    pub duration: String,
    pub status: Option<String>,
    pub tools: u32,
    pub tools_failed: u32,
    pub retries: String,
    pub usage: Vec<MetricDto>,
}

/// A page of one kept payload, redacted in Rust before it crosses.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct TranscriptDto {
    pub event_id: String,
    pub origin: String,
    pub visibility: Visibility,
    pub offset: u32,
    pub total_lines: u32,
    pub lines: Vec<String>,
    /// Why there is nothing to show, or what was left out.
    pub note: Option<String>,
}

/// One cell of a comparison. `missing` says nobody recorded it, so `text` is the reason and never
/// stands for a zero.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct CellDto {
    pub text: String,
    pub missing: bool,
}

/// One fact of one run, or of two side by side.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct CompareRowDto {
    pub name: String,
    pub a: CellDto,
    pub b: Option<CellDto>,
    /// `b - a`, or why there is none.
    pub change: Option<CellDto>,
    /// `same`, `differs` or `unknown`, for the environment.
    pub verdict: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct CompareSectionDto {
    pub title: String,
    pub rows: Vec<CompareRowDto>,
}

/// Two recorded runs side by side (#294's comparison), worded in Rust.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct ComparisonDto {
    pub a: String,
    pub b: String,
    /// Whether they can be read as like for like, and why not.
    pub verdict: String,
    /// What the evaluation results (or their absence) allow anyone to say, `a` being the baseline.
    pub claim: String,
    pub sections: Vec<CompareSectionDto>,
    /// What makes counts partial.
    pub caveats: Vec<String>,
}

/// One of #293's suggestions for a run, with the recorded events it rests on.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct SuggestionDto {
    /// Stable for one run, so a rejected one stays rejected on a reload.
    pub id: String,
    pub title: String,
    pub observation: String,
    pub suggestion: String,
    /// Which way a benefit would go. Never how much.
    pub direction: String,
    pub confidence: String,
    pub limitation: String,
    /// The first events behind it, of `evidence_total`.
    pub evidence: Vec<RowDto>,
    pub evidence_total: u32,
}

/// The diagnostics of one run (#315). Reading them changes nothing.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct DiagnosticsDto {
    pub run: String,
    /// What the run's evaluation result says, or that there is none.
    pub evaluation: String,
    pub note: String,
    pub suggestions: Vec<SuggestionDto>,
    /// All suggestions, of which `suggestions` holds the first.
    pub total: u32,
}

/// A recorded run as it stood after its first `cursor` events. Nothing is executed to make it.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct ReplayDto {
    pub cursor: u32,
    /// Events recorded in the run.
    pub total: u32,
    /// The cursor playback shows next, after waiting `wait_ms`; `None` at the end.
    pub next_cursor: Option<u32>,
    pub wait_ms: u32,
    /// Recorded time of the cursor and of the whole run, after the first event.
    pub at_ms: Option<u32>,
    pub run_ms: Option<u32>,
    /// The last events up to the cursor, oldest first.
    pub rows: Vec<RowDto>,
    /// The whole graph at the cursor (the first `MAX_GRAPH_NODES` drivers), as one delta from nothing.
    pub graph: GraphDelta,
    pub provenance: Vec<CompareRowDto>,
    /// What replay is, in words.
    pub note: String,
}

/// The closed set of things the UI can ask for. Every one is a read. There is no command that runs
/// a process, writes the store or takes a path, and an unknown command does not deserialize.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    ListRuns,
    Projection {
        run: String,
    },
    Events {
        run: String,
        after: Option<String>,
        limit: Option<u32>,
    },
    /// The graph nodes that changed after the cursor.
    Graph {
        run: String,
        after: Option<String>,
        limit: Option<u32>,
    },
    /// A page of one driver's tool calls, for an expanded node.
    DriverTools {
        run: String,
        attempt_id: String,
        driver_id: String,
        offset: u32,
        limit: Option<u32>,
    },
    /// The delegation edge into `child`, with the events behind it.
    Edge {
        run: String,
        attempt_id: String,
        child: String,
    },
    /// A window of the events that match, in event id order. No `offset`: the last window.
    Rows {
        run: String,
        filter: RowFilter,
        offset: Option<u32>,
        limit: Option<u32>,
    },
    /// A window of the waterfall. `collapsed` and `reveal` name drivers as `attempt/driver`.
    Spans {
        run: String,
        collapsed: Vec<String>,
        offset: u32,
        limit: Option<u32>,
        reveal: Option<String>,
    },
    Metrics {
        run: String,
        attempt_id: String,
        driver_id: Option<String>,
    },
    Transcript {
        run: String,
        event_id: String,
        offset: u32,
        limit: Option<u32>,
    },
    /// The recorded run after its first `at` events (no `at`: all of them), and the next frame of
    /// a playback at `speed` times the recorded pace.
    Replay {
        run: String,
        at: Option<u32>,
        speed: Option<u32>,
    },
    Compare {
        a: String,
        b: String,
    },
    /// Suggestions read from a recorded run. Nothing is applied.
    Diagnose {
        run: String,
    },
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct Request {
    pub schema_version: u32,
    pub command: Command,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Runs {
        runs: Vec<RunDto>,
    },
    Projection {
        projection: ProjectionDto,
    },
    Events {
        batch: EventBatch,
    },
    Graph {
        delta: GraphDelta,
    },
    DriverTools {
        driver_id: String,
        offset: u32,
        total: u32,
        tools: Vec<ToolCallDto>,
    },
    Edge {
        edge: EdgeDto,
        total_sources: u32,
    },
    Rows {
        /// Events in the run.
        total: u32,
        /// Events that match the filter.
        matched: u32,
        offset: u32,
        rows: Vec<RowDto>,
    },
    Spans {
        total: u32,
        offset: u32,
        /// First to last event of the run.
        run_ms: u32,
        /// The row of the driver asked for, when it is not under a collapsed one.
        reveal: Option<u32>,
        spans: Vec<SpanDto>,
    },
    Metrics {
        metrics: MetricsDto,
    },
    Transcript {
        transcript: TranscriptDto,
    },
    Replay {
        replay: Box<ReplayDto>,
    },
    Compare {
        comparison: ComparisonDto,
    },
    Diagnostics {
        diagnostics: DiagnosticsDto,
    },
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The UI and busfactory (or the trace on disk) speak different schema versions.
    SchemaMismatch,
    BadRequest,
    UnknownRun,
    /// The cursor is not a uuid.
    BadCursor,
    /// The cursor is not in the run any more: reload the projection.
    CursorUnknown,
    /// A batch did not continue from the subscriber's cursor: resubscribe from the cursor.
    Gap,
    Io,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct BridgeError {
    pub code: ErrorCode,
    /// Says what happened and what to do about it.
    pub message: String,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", wire(self.code), self.message)
    }
}

impl std::error::Error for BridgeError {}

fn err(code: ErrorCode, message: impl Into<String>) -> BridgeError {
    BridgeError {
        code,
        message: message.into(),
    }
}

/// What `handle_json` returns, so the UI gets one shape for success and failure.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Ok { reply: Reply },
    Error { error: BridgeError },
}

/// Answers one request from the runs under `root`, reading them afresh. A caller that asks more
/// than once keeps a `Bridge`.
pub fn handle(root: &Path, req: &Request) -> Result<Reply, BridgeError> {
    Bridge::new(root).handle(req)
}

/// `handle` for the wire.
pub fn handle_json(root: &Path, request: &str) -> String {
    Bridge::new(root).handle_json(request)
}

fn check_schema(req: &Request) -> Result<(), BridgeError> {
    if req.schema_version == BRIDGE_SCHEMA {
        return Ok(());
    }
    let fix = if req.schema_version < BRIDGE_SCHEMA {
        "update the desktop app to match this busfactory"
    } else {
        "update busfactory to match the desktop app"
    };
    Err(err(
        ErrorCode::SchemaMismatch,
        format!(
            "the UI speaks bridge schema {} and busfactory speaks {}: {fix}",
            req.schema_version, BRIDGE_SCHEMA
        ),
    ))
}

fn runs(rows: &[view::RunRow]) -> Vec<RunDto> {
    rows.iter()
        .map(|r| RunDto {
            id: r.id.clone(),
            state: wire(r.state),
            provider: r.provider.clone(),
            last_seen: r.last_seen.as_deref().map(|t| clean(t, TEXT)),
            events: r.events as u32,
            attempts: r.attempts as u32,
            drivers: r.drivers as u32,
            tools: r.tools as u32,
            edges: r.edges.map(|n| n as u32),
            gaps: r.gaps as u32,
            error: r.error.clone(),
        })
        .collect()
}

fn projection(run: &str, events: &[TraceEvent]) -> ProjectionDto {
    let p = project(events);
    ProjectionDto {
        schema_version: BRIDGE_SCHEMA,
        run: run.to_owned(),
        head: events.last().map(|e| e.event_id.to_string()),
        drivers: p
            .drivers
            .iter()
            .map(|a| DriverDto {
                attempt_id: a.attempt_id.to_string(),
                driver_id: clean(&a.driver_id, TEXT),
                role: a.role.as_deref().map(|r| clean(r, TEXT)),
                status: a.status.as_deref().map(|s| clean(s, TEXT)),
                evidence: a.evidence.iter().map(Into::into).collect(),
            })
            .collect(),
        tools: p.tools.iter().map(Into::into).collect(),
        edges: p.edges.iter().map(Into::into).collect(),
        gaps: p
            .gaps
            .iter()
            .map(|g| GapDto {
                position: g.position,
                attempt_id: g.attempt_id.to_string(),
                reason: clean(&g.reason, TEXT),
            })
            .collect(),
    }
}

fn unsupported(run: &str, lines: u64) -> BridgeError {
    err(
        ErrorCode::SchemaMismatch,
        format!(
            "{run} was written under another trace schema ({lines} lines skipped) and this build reads \
             schema {TRACE_SCHEMA}: open it with the busfactory that recorded it, or update busfactory"
        ),
    )
}

/// The directory of `run`. The refusal names the run and never the directory it looked in.
fn resolve(root: &Path, run: &str) -> Result<PathBuf, BridgeError> {
    view::resolve(root, run).map_err(|m| {
        let m = m.replace(&root.display().to_string(), "the recorded runs");
        err(ErrorCode::UnknownRun, m)
    })
}

fn load(root: &Path, run: &str) -> Result<Recorded, BridgeError> {
    let dir = resolve(root, run)?;
    let rec = Recorded::load(&dir).map_err(|e| err(ErrorCode::Io, format!("{run}: {e}")))?;
    if rec.events.is_empty() && rec.report.unsupported_schema > 0 {
        return Err(unsupported(run, rec.report.unsupported_schema));
    }
    Ok(rec)
}

/// The index of the first event after the cursor `after`, in events sorted by id.
fn cursor_index(
    run: &str,
    events: &[TraceEvent],
    after: Option<&str>,
) -> Result<usize, BridgeError> {
    Ok(match after {
        None => 0,
        Some(c) => {
            let id = c.parse::<uuid::Uuid>().map_err(|_| {
                err(
                    ErrorCode::BadCursor,
                    format!("{c:?} is not an event id: resubscribe from the start of the run"),
                )
            })?;
            match events.binary_search_by_key(&id, |e| e.event_id) {
                Ok(i) => i + 1,
                Err(_) => {
                    return Err(err(
                        ErrorCode::CursorUnknown,
                        format!("{run} has no event {id}: reload the projection and subscribe from its head"),
                    ))
                }
            }
        }
    })
}

/// The events of a run after `after`, at most `limit` (default 200, never over `MAX_BATCH`). `events`
/// is in event id order, as `Recorded` keeps it.
fn events_after(
    run: &str,
    events: &[TraceEvent],
    after: Option<&str>,
    limit: Option<u32>,
) -> Result<EventBatch, BridgeError> {
    let start = cursor_index(run, events, after)?;
    let n = limit.unwrap_or(DEFAULT_BATCH).clamp(1, MAX_BATCH) as usize;
    let end = (start + n).min(events.len());
    let slice = &events[start..end];
    Ok(EventBatch {
        schema_version: BRIDGE_SCHEMA,
        run: run.to_owned(),
        after: after.map(str::to_owned),
        next: slice
            .last()
            .map(|e| e.event_id.to_string())
            .or_else(|| after.map(str::to_owned)),
        events: slice.iter().map(Into::into).collect(),
        more: end < events.len(),
    })
}

/// Pushes the batches after `after` into a bounded channel until the run is caught up or the channel
/// is full, and returns how many it sent. A full channel is back-pressure, not an error: nothing is
/// dropped from the run, and the consumer's cursor says where to continue. A closed channel (the
/// UI went away) is an `Io` error.
pub fn stream(
    root: &Path,
    run: &str,
    after: Option<&str>,
    limit: Option<u32>,
    tx: &SyncSender<EventBatch>,
) -> Result<u32, BridgeError> {
    let rec = load(root, run)?;
    let mut cursor = after.map(str::to_owned);
    let mut sent = 0;
    loop {
        let batch = events_after(run, &rec.events, cursor.as_deref(), limit)?;
        if batch.events.is_empty() {
            return Ok(sent);
        }
        let (next, more) = (batch.next.clone(), batch.more);
        match tx.try_send(batch) {
            Ok(()) => sent += 1,
            Err(TrySendError::Full(_)) => return Ok(sent),
            Err(TrySendError::Disconnected(_)) => {
                return Err(err(ErrorCode::Io, "the subscriber went away"))
            }
        }
        cursor = next;
        if !more {
            return Ok(sent);
        }
    }
}

/// The UI side of a subscription: the run, the cursor (the last event id applied) and the checks
/// that make a missed or reordered batch a `Gap` instead of a silent hole.
#[derive(Clone, Debug, PartialEq)]
pub struct Subscriber {
    pub run: String,
    pub cursor: Option<String>,
}

impl Subscriber {
    /// The request that asks for the events after the cursor. After a gap, an error or a dropped
    /// connection this is the resubscribe.
    pub fn request(&self, limit: Option<u32>) -> Request {
        Request {
            schema_version: BRIDGE_SCHEMA,
            command: Command::Events {
                run: self.run.clone(),
                after: self.cursor.clone(),
                limit,
            },
        }
    }

    /// Applies `batch` and returns how many events it held, or a `Gap` (or `SchemaMismatch`) error
    /// that leaves the cursor where it was. A batch applies only when it continues from the cursor,
    /// its events ascend strictly and `next` is the last of them.
    pub fn apply(&mut self, batch: &EventBatch) -> Result<usize, BridgeError> {
        if batch.schema_version != BRIDGE_SCHEMA {
            return Err(err(
                ErrorCode::SchemaMismatch,
                format!(
                    "a batch in bridge schema {} reached a UI that speaks {}: update the desktop app and busfactory together",
                    batch.schema_version, BRIDGE_SCHEMA
                ),
            ));
        }
        let ascending = batch
            .events
            .windows(2)
            .all(|w| w[0].event_id < w[1].event_id);
        let continues = batch.run == self.run && batch.after == self.cursor;
        let ends_at_next = match batch.events.last() {
            Some(last) => batch.next.as_deref() == Some(last.event_id.as_str()),
            None => batch.next == batch.after,
        };
        let starts_after = match (batch.events.first(), &self.cursor) {
            (Some(first), Some(c)) => first.event_id > *c,
            _ => true,
        };
        if !(continues && ascending && ends_at_next && starts_after) {
            return Err(err(
                ErrorCode::Gap,
                format!(
                    "the batch continues from {:?} but the cursor is {:?}: resubscribe from the cursor",
                    batch.after, self.cursor
                ),
            ));
        }
        self.cursor = batch.next.clone();
        Ok(batch.events.len())
    }

    /// Takes the head of a freshly loaded projection as the cursor, for after `CursorUnknown`.
    pub fn resync(&mut self, projection: &ProjectionDto) {
        self.cursor = projection.head.clone();
    }
}
