//! The reads behind the timeline and the inspector (#311): windows of the event list and of the
//! waterfall, the numbers of a node, and one kept payload a page at a time. Every reply is bounded,
//! so no reply grows with the length of the run.

use std::collections::{HashMap, HashSet};

use busfactory_trace::view::{self, clean, millis, NOT_REPORTED};
use busfactory_trace::{EventKind, Metric, ToolOutcome, TraceEvent};
use uuid::Uuid;

use super::{Run, MAX_ROWS, TEXT};
use crate::*;

/// The most transcript lines in one page: at 500 characters a line this stays under 1 MB.
const MAX_LINES: u32 = 200;

pub(super) struct Matched {
    filter: RowFilter,
    /// Events already looked at.
    scanned: usize,
    rows: Vec<u32>,
}

#[derive(Clone, Copy)]
enum Item {
    Driver(usize),
    Tool(usize),
    /// A delegation with no tool call of its own to show: the child's index.
    DriverHandoff(usize),
}

pub(super) struct Waterfall {
    events: usize,
    collapsed: Vec<String>,
    /// Item, depth, direct children.
    rows: Vec<(Item, u32, u32)>,
    /// Tool calls that delegated.
    driver_handoffs: HashSet<usize>,
}

fn redacted(s: &str) -> String {
    static REDACTOR: std::sync::OnceLock<busfactory_trace::Redactor> = std::sync::OnceLock::new();
    clean(
        &REDACTOR
            .get_or_init(busfactory_trace::Redactor::new)
            .redact(s),
        TEXT,
    )
}

fn failed(e: &TraceEvent) -> bool {
    matches!(
        e.kind,
        EventKind::ToolFailed
            | EventKind::AttemptFailed
            | EventKind::GapDetected
            | EventKind::TraceWarning
    )
}

/// Whether `e` passes `f`. `kind` is `f.kind` parsed once, and `notes` remembers which notes held
/// the needle: a long run repeats a handful of them, and redacting is the costly part.
fn matches(
    e: &TraceEvent,
    f: &RowFilter,
    kind: Option<EventKind>,
    needle: &str,
    notes: &mut HashMap<String, bool>,
) -> bool {
    let mut id = Uuid::encode_buffer();
    // The webview filters by the cleaned ids it was given (#317).
    let other = |want: &Option<String>, have: Option<&str>| {
        want.as_deref()
            .is_some_and(|w| have.map(|h| clean(h, TEXT)).as_deref() != Some(w))
    };
    if f.attempt_id
        .as_ref()
        .is_some_and(|a| e.attempt_id.as_hyphenated().encode_lower(&mut id) != a)
        || other(&f.driver_id, e.driver_id.as_deref())
        || other(&f.tool_use_id, e.native.tool_use_id.as_deref())
        || (f.kind.is_some() && kind != Some(e.kind))
        || f.level.is_some_and(|l| Visibility::from(e.visibility) != l)
        || (f.failures && !failed(e))
    {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    let has = |s: &str| s.to_lowercase().contains(needle);
    // Cheapest first, and nothing after the first hit.
    e.driver_id.as_deref().is_some_and(has)
        || e.native.tool_use_id.as_deref().is_some_and(has)
        || has(e.event_id.as_hyphenated().encode_lower(&mut id))
        || has(&wire(e.kind))
        || has(&wire(e.origin))
        // Searched as it is shown, so a search cannot probe for what redaction hid.
        || *notes
            .entry(view::note(e))
            .or_insert_with_key(|note| has(&redacted(note)))
}

pub(super) fn row(e: &TraceEvent) -> RowDto {
    RowDto {
        event: e.into(),
        note: redacted(&view::note(e)),
        failed: failed(e),
        artifact: (e.kind == EventKind::ArtifactCreated)
            .then(|| redacted(e.data["name"].as_str().unwrap_or("unnamed artifact"))),
        has_transcript: e.payload_ref.is_some(),
    }
}

fn seconds(ms: i64) -> String {
    format!("{:.3} s", ms as f64 / 1000.0)
}

fn metric(m: &Metric) -> MetricDto {
    MetricDto {
        name: clean(&m.name, TEXT),
        text: m.value.map_or_else(
            || NOT_REPORTED.into(),
            |v| format!("{v} {}", clean(&m.unit, TEXT)),
        ),
        quality: Some(wire(m.quality)),
        source: Some(clean(&m.source, TEXT)),
    }
}

impl Run {
    pub(super) fn event(&self, run: &str, event_id: &str) -> Result<&TraceEvent, BridgeError> {
        event_id
            .parse::<Uuid>()
            .ok()
            .and_then(|id| self.events.binary_search_by_key(&id, |e| e.event_id).ok())
            .map(|i| &self.events[i])
            .ok_or_else(|| {
                err(
                    ErrorCode::BadRequest,
                    format!("{run} has no such event: reload the run"),
                )
            })
    }

    pub(super) fn rows(
        &mut self,
        filter: &RowFilter,
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> Reply {
        let n = limit.unwrap_or(MAX_ROWS).clamp(1, MAX_ROWS) as usize;
        let total = self.events.len();
        let all = *filter == RowFilter::default();
        if !all {
            let m = match &mut self.matched {
                Some(m) if m.filter == *filter => m,
                slot => slot.insert(Matched {
                    filter: filter.clone(),
                    scanned: 0,
                    rows: Vec::new(),
                }),
            };
            let needle = filter.search.trim().to_lowercase();
            let kind: Option<EventKind> = filter
                .kind
                .as_ref()
                .and_then(|k| serde_json::from_value(k.as_str().into()).ok());
            // One driver's rows come from its own index, not from the whole run.
            let own: Option<&[u32]> = filter
                .attempt_id
                .as_ref()
                .and_then(|a| a.parse::<Uuid>().ok())
                .zip(filter.driver_id.clone())
                .map(|(a, id)| {
                    // The webview sends the cleaned id it was given (#317); the index has the raw one.
                    let raw = self
                        .by_driver
                        .keys()
                        .find(|(at, k)| *at == a && clean(k, TEXT) == id)
                        .map_or(id, |(_, k)| k.clone());
                    self.by_driver.get(&(a, raw)).map_or(&[][..], Vec::as_slice)
                });
            let end = own.map_or(total, <[u32]>::len);
            let mut notes = HashMap::new();
            for j in m.scanned..end {
                let i = own.map_or(j, |o| o[j] as usize);
                if matches(&self.events[i], filter, kind, &needle, &mut notes) {
                    m.rows.push(i as u32);
                }
            }
            self.scanned += (end - m.scanned) as u64;
            m.scanned = end;
        }
        let matched = if all {
            None
        } else {
            self.matched.as_ref().map(|m| &m.rows)
        };
        let count = matched.map_or(total, Vec::len);
        let start = offset.map_or(count.saturating_sub(n), |o| (o as usize).min(count));
        let rows = (start..count.min(start + n))
            .map(|i| row(&self.events[matched.map_or(i, |m| m[i] as usize)]))
            .collect();
        Reply::Rows {
            total: total as u32,
            matched: count as u32,
            offset: start as u32,
            rows,
        }
    }

    /// Drivers as a tree, each followed by its tool calls and children in the order they began.
    fn order(&self, collapsed: &[String]) -> Waterfall {
        let p = self.projector.so_far();
        // Per driver, (position it began at, item).
        let mut under: Vec<Vec<(u64, Item)>> = vec![Vec::new(); p.drivers.len()];
        let mut roots: Vec<(u64, Item)> = Vec::new();
        let mut driver_handoffs = HashSet::new();
        for (i, a) in p.drivers.iter().enumerate() {
            let began = a.evidence.first().map_or(0, |e| e.position);
            let edge = self.projector.edge(i);
            let parent = edge
                .as_ref()
                .and_then(|e| e.parent.as_deref())
                .and_then(|id| self.projector.driver_index(a.attempt_id, id))
                .filter(|j| *j != i);
            let Some(j) = parent else {
                roots.push((began, Item::Driver(i)));
                continue;
            };
            let edge = edge.unwrap_or_else(|| unreachable!("a parent comes from an edge"));
            let at = edge.sources.first().map_or(began, |s| s.position);
            match edge
                .via_tool_use_id
                .as_deref()
                .and_then(|tu| self.projector.tool_index(a.attempt_id, tu))
            {
                Some(t) => {
                    driver_handoffs.insert(t);
                }
                None => under[j].push((at, Item::DriverHandoff(i))),
            }
            under[j].push((began, Item::Driver(i)));
        }
        // Each driver's calls are already listed, so the driver is looked up once and not per call.
        let began = |i: usize| p.tools[i].evidence.first().map_or(0, |e| e.position);
        for ((attempt, id), calls) in &self.tools {
            let items = calls.calls.iter().map(|i| (began(*i), Item::Tool(*i)));
            match self.projector.driver_index(*attempt, id) {
                Some(a) => under[a].extend(items),
                None => roots.extend(items),
            }
        }
        let unowned = (0..self.counted.len()).filter(|i| self.counted[*i].is_none());
        roots.extend(unowned.map(|i| (began(i), Item::Tool(i))));
        for list in &mut under {
            list.sort_by_key(|(at, _)| *at);
        }
        roots.sort_by_key(|(at, _)| *at);

        let folded: HashSet<&str> = collapsed.iter().map(String::as_str).collect();
        let mut rows = Vec::new();
        let mut seen = vec![false; p.drivers.len()];
        // A parent loop in a damaged trace leaves drivers no root reaches; they are roots too.
        let spare = (0..p.drivers.len()).map(|i| (0, Item::Driver(i)));
        for (_, root) in roots.into_iter().chain(spare) {
            let mut stack = vec![(root, 0u32)];
            while let Some((item, depth)) = stack.pop() {
                let Item::Driver(i) = item else {
                    rows.push((item, depth, 0));
                    continue;
                };
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                rows.push((item, depth, under[i].len() as u32));
                let a = &p.drivers[i];
                let key = format!("{}/{}", a.attempt_id, clean(&a.driver_id, TEXT));
                if folded.contains(key.as_str()) {
                    // Folded away, not lost: nothing below may come back as a root.
                    let mut below = vec![i];
                    while let Some(k) = below.pop() {
                        for (_, c) in &under[k] {
                            if let Item::Driver(c) = c {
                                if !std::mem::replace(&mut seen[*c], true) {
                                    below.push(*c);
                                }
                            }
                        }
                    }
                } else {
                    stack.extend(under[i].iter().rev().map(|(_, c)| (*c, depth + 1)));
                }
            }
        }
        Waterfall {
            events: self.events.len(),
            collapsed: collapsed.to_vec(),
            rows,
            driver_handoffs,
        }
    }

    fn span(&self, w: &Waterfall, (item, depth, children): (Item, u32, u32), t0: i64) -> SpanDto {
        let p = self.projector.so_far();
        let event = |position: u64| &self.events[position as usize - 1];
        let at = |e: &TraceEvent| millis(&e.observed_at).map(|ms| (ms - t0).max(0) as u32);
        let (kind, attempt, driver, tool, first, end, label, status, bad) = match item {
            Item::Driver(i) => {
                let a = &p.drivers[i];
                let end = a
                    .evidence
                    .iter()
                    .map(|e| event(e.position))
                    .find(|e| e.kind == EventKind::DriverStopped);
                let status = a
                    .status
                    .clone()
                    .unwrap_or_else(|| if end.is_some() { "stopped" } else { "running" }.into());
                let tools_failed = self
                    .tools
                    .get(&(a.attempt_id, a.driver_id.clone()))
                    .map_or(0, |t| t.failed);
                (
                    SpanKind::Driver,
                    a.attempt_id,
                    Some(a.driver_id.clone()),
                    None,
                    a.evidence.first().map(|e| event(e.position)),
                    end,
                    a.role.clone().unwrap_or_else(|| a.driver_id.clone()),
                    status.clone(),
                    status == "failed" || tools_failed > 0,
                )
            }
            Item::Tool(i) => {
                let t = &p.tools[i];
                let end = (t.outcome != ToolOutcome::Unknown)
                    .then(|| t.evidence.iter().map(|e| event(e.position)))
                    .and_then(|mut es| {
                        es.find(|e| {
                            matches!(e.kind, EventKind::ToolCompleted | EventKind::ToolFailed)
                        })
                    });
                (
                    if w.driver_handoffs.contains(&i) {
                        SpanKind::DriverHandoff
                    } else {
                        SpanKind::Tool
                    },
                    t.attempt_id,
                    t.driver_id.clone(),
                    Some(t.tool_use_id.clone()),
                    t.evidence.first().map(|e| event(e.position)),
                    end,
                    t.name.clone().unwrap_or_else(|| "tool".into()),
                    match t.outcome {
                        ToolOutcome::Completed => "completed",
                        ToolOutcome::Failed => "failed",
                        ToolOutcome::Unknown => "no end recorded",
                    }
                    .into(),
                    t.outcome == ToolOutcome::Failed,
                )
            }
            Item::DriverHandoff(i) => {
                let a = &p.drivers[i];
                let edge = self.projector.edge(i);
                let first = edge
                    .as_ref()
                    .and_then(|e| e.sources.first())
                    .map(|s| event(s.position));
                let child = a.role.clone().unwrap_or_else(|| a.driver_id.clone());
                (
                    SpanKind::DriverHandoff,
                    a.attempt_id,
                    edge.as_ref().and_then(|e| e.parent.clone()),
                    edge.and_then(|e| e.via_tool_use_id),
                    first,
                    first,
                    format!("driver_handoff to {child}"),
                    "delegated".into(),
                    false,
                )
            }
        };
        let start_ms = first.and_then(at);
        let end_ms = end.and_then(at);
        let collapsed = matches!(item, Item::Driver(i) if w.collapsed.iter().any(|k| {
            let a = &p.drivers[i];
            *k == format!("{}/{}", a.attempt_id, clean(&a.driver_id, TEXT))
        }));
        SpanDto {
            kind,
            attempt_id: attempt.to_string(),
            driver_id: driver.map(|a| clean(&a, TEXT)),
            tool_use_id: tool.map(|t| clean(&t, TEXT)),
            event_id: first.map(|e| e.event_id.to_string()),
            depth,
            label: redacted(&label),
            status: redacted(&status),
            failed: bad,
            start_ms,
            end_ms,
            duration: match (start_ms, end_ms) {
                (Some(a), Some(b)) => seconds(i64::from(b.saturating_sub(a))),
                (Some(_), None) => "not ended".into(),
                _ => NOT_REPORTED.into(),
            },
            children,
            collapsed,
        }
    }

    pub(super) fn spans(
        &mut self,
        collapsed: &[String],
        offset: u32,
        limit: Option<u32>,
        reveal: Option<&str>,
    ) -> Reply {
        let w = match self.waterfall.take() {
            Some(w) if w.events == self.events.len() && w.collapsed == collapsed => w,
            _ => self.order(collapsed),
        };
        let n = limit.unwrap_or(MAX_ROWS).clamp(1, MAX_ROWS) as usize;
        let clock = |e: Option<&TraceEvent>| e.and_then(|e| millis(&e.observed_at));
        let t0 = clock(self.events.first()).unwrap_or(0);
        let run_ms = (clock(self.events.last()).unwrap_or(t0) - t0).max(0) as u32;
        let p = self.projector.so_far();
        let reveal = reveal.and_then(|key| {
            w.rows.iter().position(|(item, ..)| {
                matches!(item, Item::Driver(i) if {
                    let a = &p.drivers[*i];
                    format!("{}/{}", a.attempt_id, clean(&a.driver_id, TEXT)) == key
                })
            })
        });
        let reply = Reply::Spans {
            total: w.rows.len() as u32,
            offset,
            run_ms,
            reveal: reveal.map(|i| i as u32),
            spans: w
                .rows
                .iter()
                .skip(offset as usize)
                .take(n)
                .map(|r| self.span(&w, *r, t0))
                .collect(),
        };
        self.waterfall = Some(w);
        reply
    }

    pub(super) fn metrics(
        &mut self,
        run: &str,
        attempt_id: &str,
        driver_id: Option<&str>,
    ) -> Result<Reply, BridgeError> {
        let attempt: Uuid = attempt_id
            .parse()
            .map_err(|_| err(ErrorCode::BadRequest, format!("{run} has no such attempt")))?;
        // `driver_id` is the cleaned id the webview was given (#317); the indexes use the raw one.
        let raw = match driver_id {
            Some(id) => {
                let i = self.driver(run, attempt_id, id)?;
                Some(self.projector.so_far().drivers[i].driver_id.clone())
            }
            None => None,
        };
        // One driver's events, from its index; none for the whole attempt, whose numbers are kept.
        let mine: Vec<&TraceEvent> = raw
            .as_ref()
            .and_then(|a| self.by_driver.get(&(attempt, a.clone())))
            .into_iter()
            .flatten()
            .map(|i| &self.events[*i as usize])
            .collect();
        self.scanned += mine.len() as u64;
        let p = self.projector.so_far();
        let (status, used): (Option<String>, Vec<Metric>) = match driver_id {
            Some(id) => {
                let i = self.driver(run, attempt_id, id)?;
                // The latest report of each number wins.
                let mut used: Vec<Metric> = Vec::new();
                for e in &mine {
                    if e.kind == EventKind::UsageReported
                        && e.corroborates.is_none()
                        && e.data["scope"] == "driver"
                    {
                        let more: Vec<Metric> =
                            serde_json::from_value(e.data["metrics"].clone()).unwrap_or_default();
                        for m in more {
                            used.retain(|x| x.name != m.name);
                            used.push(m);
                        }
                    }
                }
                (p.drivers[i].status.clone(), used)
            }
            None => {
                let a = p.attempts.iter().find(|a| a.attempt_id == attempt);
                (
                    a.and_then(|a| a.status.map(wire)),
                    a.map(|a| a.usage.clone()).unwrap_or_default(),
                )
            }
        };
        let mut usage: Vec<MetricDto> = used.iter().map(metric).collect();
        // Tokens and cost are always rows, so a vendor that says nothing is seen to say nothing.
        for (name, unit) in [("tokens", "tokens"), ("cost", "usd")] {
            if !used.iter().any(|m| m.unit == unit) {
                usage.push(MetricDto {
                    name: name.into(),
                    text: NOT_REPORTED.into(),
                    quality: None,
                    source: None,
                });
            }
        }
        let (duration, calls, bad) = match driver_id {
            Some(_) => {
                let t = raw
                    .as_ref()
                    .and_then(|r| self.tools.get(&(attempt, r.clone())));
                (
                    view::elapsed(&mine),
                    t.map_or(0, |t| t.calls.len() as u32),
                    t.map_or(0, |t| t.failed),
                )
            }
            None => {
                let t = self.attempts.get(&attempt);
                // The first and the last on the clock say as much as every event between them.
                let ends: Vec<&TraceEvent> = t
                    .and_then(|t| t.clock)
                    .into_iter()
                    .flatten()
                    .map(|(_, i)| &self.events[i as usize])
                    .collect();
                (
                    view::elapsed(&ends),
                    t.map_or(0, |t| t.tools),
                    t.map_or(0, |t| t.failed),
                )
            }
        };
        Ok(Reply::Metrics {
            metrics: MetricsDto {
                duration,
                status: status.map(|s| redacted(&s)),
                tools: calls,
                tools_failed: bad,
                // No event of this schema records a retry.
                retries: NOT_REPORTED.into(),
                usage,
            },
        })
    }

    pub(super) fn transcript(
        &self,
        run: &str,
        event_id: &str,
        offset: u32,
        limit: Option<u32>,
    ) -> Result<Reply, BridgeError> {
        let e = self.event(run, event_id)?;
        let kept = e
            .payload_ref
            .as_deref()
            .and_then(|r| view::transcript(&self.dir, r));
        let (lines, note) = match kept {
            Some((lines, cut)) => (
                lines,
                cut.then(|| "cut at 1 MiB, the most a view reads".to_owned()),
            ),
            None => (
                Vec::new(),
                Some(if e.payload_ref.is_some() {
                    "the payload is not in the run directory (unavailable)".into()
                } else {
                    "no payload was kept for this event (unavailable)".into()
                }),
            ),
        };
        let n = limit.unwrap_or(MAX_LINES).clamp(1, MAX_LINES) as usize;
        Ok(Reply::Transcript {
            transcript: TranscriptDto {
                event_id: e.event_id.to_string(),
                origin: wire(e.origin),
                visibility: e.visibility.into(),
                offset,
                total_lines: lines.len() as u32,
                lines: lines.into_iter().skip(offset as usize).take(n).collect(),
                note,
            },
        })
    }
}
