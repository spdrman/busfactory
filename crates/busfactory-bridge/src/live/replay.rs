//! Recorded replay (#314): the run as it stood at a cursor, from `busfactory-trace`'s snapshots. Only
//! reads what the run already holds.

use std::collections::HashMap;

use busfactory_trace::view::{millis, LEVELS_LEGEND, PARENT_UNAVAILABLE};
use busfactory_trace::ToolOutcome;

use super::{page, Run, MAX_GRAPH_NODES};
use crate::compare::provenance_rows;
use crate::*;

/// The most events listed under the cursor.
const TAIL: usize = 100;
const NOTE: &str = "Recorded replay: this shows what was recorded and runs no model and no tool. A rerun is a new run with its own provenance, and its outcome may differ.";

impl Run {
    pub(super) fn replay(&mut self, run: &str, at: Option<u32>, speed: Option<u32>) -> Reply {
        self.replay.extend(&self.events);
        let total = self.events.len();
        let cursor = at.map_or(total, |c| (c as usize).min(total));
        let projector = self.replay.at(&self.events, cursor);
        let p = projector.so_far();
        // Per agent: tool calls, failed, never ended.
        let mut tools: HashMap<_, (u32, u32, u32)> = HashMap::new();
        for t in &p.tools {
            if let Some(agent) = &t.agent_id {
                let c = tools.entry((t.attempt_id, agent.as_str())).or_default();
                c.0 += 1;
                c.1 += u32::from(t.outcome == ToolOutcome::Failed);
                c.2 += u32::from(t.outcome == ToolOutcome::Unknown);
            }
        }
        let shown = &self.events[..cursor];
        let clock = |i: usize| self.events.get(i).and_then(|e| millis(&e.observed_at));
        let since = |i: Option<usize>| Some((clock(i?)? - clock(0)?).max(0) as u32);
        let next = self
            .replay
            .next_frame(&self.events, cursor, speed.unwrap_or(1));
        Reply::Replay {
            replay: Box::new(ReplayDto {
                cursor: cursor as u32,
                total: total as u32,
                next_cursor: next.map(|n| n.0 as u32),
                wait_ms: next.map_or(0, |n| n.1),
                at_ms: since(cursor.checked_sub(1)),
                run_ms: since(total.checked_sub(1)),
                rows: shown[cursor.saturating_sub(TAIL)..]
                    .iter()
                    .map(page::row)
                    .collect(),
                graph: GraphDelta {
                    schema_version: BRIDGE_SCHEMA,
                    run: run.to_owned(),
                    after: None,
                    next: shown.last().map(|e| e.event_id.to_string()),
                    more: false,
                    workflow_run_id: shown.first().map(|e| e.workflow_run_id.to_string()),
                    events: cursor as u32,
                    agents: p.agents.len() as u32,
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
                    nodes: p
                        .agents
                        .iter()
                        .enumerate()
                        .take(MAX_GRAPH_NODES as usize)
                        .map(|(i, a)| {
                            let counts = tools.get(&(a.attempt_id, a.agent_id.as_str()));
                            self.node(&projector, i, counts.copied().unwrap_or_default())
                        })
                        .collect(),
                    levels: LEVELS_LEGEND.into(),
                    parent_unavailable: PARENT_UNAVAILABLE.into(),
                },
                provenance: provenance_rows(&self.dir, None),
                note: NOTE.into(),
            }),
        }
    }
}
