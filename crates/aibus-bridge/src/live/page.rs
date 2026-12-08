//! The reads behind the timeline and the inspector (#311): windows of the event list and of the
//! waterfall, the numbers of a node, and one kept payload a page at a time. Every reply is bounded,
//! so no reply grows with the length of the run.

use std::collections::{HashMap, HashSet};

use aibus_trace::view::{self, clean, millis, NOT_REPORTED};
use aibus_trace::{EventKind, Metric, ToolOutcome, TraceEvent};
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
    Agent(usize),
    Tool(usize),
    /// A delegation with no tool call of its own to show: the child's index.
    Handoff(usize),
}

pub(super) struct Waterfall {
    events: usize,
    collapsed: Vec<String>,
    /// Item, depth, direct children.
    rows: Vec<(Item, u32, u32)>,
    /// Tool calls that delegated.
    handoffs: HashSet<usize>,
}

fn redacted(s: &str) -> String {
    static REDACTOR: std::sync::OnceLock<aibus_trace::Redactor> = std::sync::OnceLock::new();
    clean(
        &REDACTOR.get_or_init(aibus_trace::Redactor::new).redact(s),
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

fn matches(e: &TraceEvent, f: &RowFilter, needle: &str) -> bool {
    // The webview filters by the cleaned ids it was given.
    let other = |want: &Option<String>, have: Option<&str>| {
        want.as_deref()
            .is_some_and(|w| have.map(|h| clean(h, TEXT)).as_deref() != Some(w))
    };
    if f.attempt_id
        .as_ref()
        .is_some_and(|a| e.attempt_id.to_string() != *a)
        || other(&f.agent_id, e.agent_id.as_deref())
        || other(&f.tool_use_id, e.native.tool_use_id.as_deref())
        || f.kind.as_ref().is_some_and(|k| wire(e.kind) != *k)
        || f.level.is_some_and(|l| Visibility::from(e.visibility) != l)
        || (f.failures && !failed(e))
    {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    let ids = [
        e.agent_id.as_deref(),
        e.native.tool_use_id.as_deref(),
        Some(&e.event_id.to_string()),
        Some(&wire(e.kind)),
        Some(&wire(e.origin)),
        // Searched as it is shown, so a search cannot probe for what redaction hid.
        Some(&redacted(&view::note(e))),
    ]
    .iter()
    .flatten()
    .any(|s| s.to_lowercase().contains(needle));
    ids
}

fn row(e: &TraceEvent) -> RowDto {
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
            for (i, e) in self.events.iter().enumerate().skip(m.scanned) {
                if matches(e, filter, &needle) {
                    m.rows.push(i as u32);
                }
            }
            m.scanned = total;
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

    /// Agents as a tree, each followed by its tool calls and children in the order they began.
    fn order(&self, collapsed: &[String]) -> Waterfall {
        let p = self.projector.so_far();
        let tool_of: HashMap<(Uuid, &str), usize> = p
            .tools
            .iter()
            .enumerate()
            .map(|(i, t)| ((t.attempt_id, t.tool_use_id.as_str()), i))
            .collect();
        // Per agent, (position it began at, item).
        let mut under: Vec<Vec<(u64, Item)>> = vec![Vec::new(); p.agents.len()];
        let mut roots: Vec<(u64, Item)> = Vec::new();
        let mut handoffs = HashSet::new();
        for (i, a) in p.agents.iter().enumerate() {
            let began = a.evidence.first().map_or(0, |e| e.position);
            let edge = self.projector.edge(i);
            let parent = edge
                .as_ref()
                .and_then(|e| e.parent.as_deref())
                .and_then(|id| self.projector.agent_index(a.attempt_id, id))
                .filter(|j| *j != i);
            let Some(j) = parent else {
                roots.push((began, Item::Agent(i)));
                continue;
            };
            let edge = edge.unwrap_or_else(|| unreachable!("a parent comes from an edge"));
            let at = edge.sources.first().map_or(began, |s| s.position);
            match edge
                .via_tool_use_id
                .as_deref()
                .and_then(|tu| tool_of.get(&(a.attempt_id, tu)))
            {
                Some(t) => {
                    handoffs.insert(*t);
                }
                None => under[j].push((at, Item::Handoff(i))),
            }
            under[j].push((began, Item::Agent(i)));
        }
        for (i, t) in p.tools.iter().enumerate() {
            let began = t.evidence.first().map_or(0, |e| e.position);
            match t
                .agent_id
                .as_deref()
                .and_then(|id| self.projector.agent_index(t.attempt_id, id))
            {
                Some(a) => under[a].push((began, Item::Tool(i))),
                None => roots.push((began, Item::Tool(i))),
            }
        }
        for list in &mut under {
            list.sort_by_key(|(at, _)| *at);
        }
        roots.sort_by_key(|(at, _)| *at);

        let folded: HashSet<&str> = collapsed.iter().map(String::as_str).collect();
        let mut rows = Vec::new();
        let mut seen = vec![false; p.agents.len()];
        // A parent loop in a damaged trace leaves agents no root reaches; they are roots too.
        let spare = (0..p.agents.len()).map(|i| (0, Item::Agent(i)));
        for (_, root) in roots.into_iter().chain(spare) {
            let mut stack = vec![(root, 0u32)];
            while let Some((item, depth)) = stack.pop() {
                let Item::Agent(i) = item else {
                    rows.push((item, depth, 0));
                    continue;
                };
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                rows.push((item, depth, under[i].len() as u32));
                let a = &p.agents[i];
                let key = format!("{}/{}", a.attempt_id, clean(&a.agent_id, TEXT));
                if folded.contains(key.as_str()) {
                    // Folded away, not lost: nothing below may come back as a root.
                    let mut below = vec![i];
                    while let Some(k) = below.pop() {
                        for (_, c) in &under[k] {
                            if let Item::Agent(c) = c {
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
            handoffs,
        }
    }

    fn span(&self, w: &Waterfall, (item, depth, children): (Item, u32, u32), t0: i64) -> SpanDto {
        let p = self.projector.so_far();
        let event = |position: u64| &self.events[position as usize - 1];
        let at = |e: &TraceEvent| millis(&e.observed_at).map(|ms| (ms - t0).max(0) as u32);
        let (kind, attempt, agent, tool, first, end, label, status, bad) = match item {
            Item::Agent(i) => {
                let a = &p.agents[i];
                let end = a
                    .evidence
                    .iter()
                    .map(|e| event(e.position))
                    .find(|e| e.kind == EventKind::AgentStopped);
                let status = a
                    .status
                    .clone()
                    .unwrap_or_else(|| if end.is_some() { "stopped" } else { "running" }.into());
                let tools_failed = self
                    .tools
                    .get(&(a.attempt_id, a.agent_id.clone()))
                    .map_or(0, |t| t.failed);
                (
                    SpanKind::Agent,
                    a.attempt_id,
                    Some(a.agent_id.clone()),
                    None,
                    a.evidence.first().map(|e| event(e.position)),
                    end,
                    a.role.clone().unwrap_or_else(|| a.agent_id.clone()),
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
                    if w.handoffs.contains(&i) {
                        SpanKind::Handoff
                    } else {
                        SpanKind::Tool
                    },
                    t.attempt_id,
                    t.agent_id.clone(),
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
            Item::Handoff(i) => {
                let a = &p.agents[i];
                let edge = self.projector.edge(i);
                let first = edge
                    .as_ref()
                    .and_then(|e| e.sources.first())
                    .map(|s| event(s.position));
                let child = a.role.clone().unwrap_or_else(|| a.agent_id.clone());
                (
                    SpanKind::Handoff,
                    a.attempt_id,
                    edge.as_ref().and_then(|e| e.parent.clone()),
                    edge.and_then(|e| e.via_tool_use_id),
                    first,
                    first,
                    format!("handoff to {child}"),
                    "delegated".into(),
                    false,
                )
            }
        };
        let start_ms = first.and_then(at);
        let end_ms = end.and_then(at);
        let collapsed = matches!(item, Item::Agent(i) if w.collapsed.iter().any(|k| {
            let a = &p.agents[i];
            *k == format!("{}/{}", a.attempt_id, clean(&a.agent_id, TEXT))
        }));
        SpanDto {
            kind,
            attempt_id: attempt.to_string(),
            agent_id: agent.map(|a| clean(&a, TEXT)),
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
                matches!(item, Item::Agent(i) if {
                    let a = &p.agents[*i];
                    format!("{}/{}", a.attempt_id, clean(&a.agent_id, TEXT)) == key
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
        &self,
        run: &str,
        attempt_id: &str,
        agent_id: Option<&str>,
    ) -> Result<Reply, BridgeError> {
        let attempt: Uuid = attempt_id
            .parse()
            .map_err(|_| err(ErrorCode::BadRequest, format!("{run} has no such attempt")))?;
        let p = self.projector.so_far();
        // `agent_id` is the cleaned id the webview was given.
        let asked = |id: Option<&str>| {
            agent_id.is_none_or(|a| id.map(|id| clean(id, TEXT)).as_deref() == Some(a))
        };
        let mine: Vec<&TraceEvent> = self
            .events
            .iter()
            .filter(|e| e.attempt_id == attempt && asked(e.agent_id.as_deref()))
            .collect();
        let (status, used): (Option<String>, Vec<Metric>) = match agent_id {
            Some(id) => {
                let i = self.agent(run, attempt_id, id)?;
                // The latest report of each number wins.
                let mut used: Vec<Metric> = Vec::new();
                for e in &mine {
                    if e.kind == EventKind::UsageReported
                        && e.corroborates.is_none()
                        && e.data["scope"] == "agent"
                    {
                        let more: Vec<Metric> =
                            serde_json::from_value(e.data["metrics"].clone()).unwrap_or_default();
                        for m in more {
                            used.retain(|x| x.name != m.name);
                            used.push(m);
                        }
                    }
                }
                (p.agents[i].status.clone(), used)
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
        let tools = p
            .tools
            .iter()
            .filter(|t| t.attempt_id == attempt && asked(t.agent_id.as_deref()));
        let (mut calls, mut bad) = (0, 0);
        for t in tools {
            calls += 1;
            bad += u32::from(t.outcome == ToolOutcome::Failed);
        }
        Ok(Reply::Metrics {
            metrics: MetricsDto {
                duration: view::elapsed(&mine),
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
