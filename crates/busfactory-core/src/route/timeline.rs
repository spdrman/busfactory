use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;
use uuid::Uuid;

use super::durable::{peek, stop, Record};
use super::sched::{EventKind, RouteScheduler, Status};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Queue,
    Gate,
    Run,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Segment {
    pub kind: Kind,
    pub attempt: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub open: bool,
    pub failed: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub stop: String,
    pub critical: bool,
    pub segments: Vec<Segment>,
    pub telemetry: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Totals {
    pub wall_ms: u64,
    pub stop_ms: u64,
    pub parallel: u32,
    pub widest: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Timeline {
    pub rows: Vec<Row>,
    pub totals: Totals,
}

impl Timeline {
    pub fn attach_telemetry(&mut self, plan: &Value, reports: &[Value]) {
        let mut unclaimed: Vec<&Value> = reports.iter().collect();
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        for row in &mut self.rows {
            let Some(driver) = plan["stops"]
                .as_array()
                .and_then(|all| {
                    all.iter()
                        .find(|p| p["key"] == row.stop.as_str() && p["runtime"] == "attached")
                })
                .map(|p| p["driver"].as_str().unwrap_or_default())
            else {
                continue;
            };
            let report = crate::attach::pick_report(&mut unclaimed, route, &row.stop, driver);
            row.telemetry = Some(crate::attach::telemetry_text(
                report.unwrap_or(&Value::Null),
            ));
        }
    }
}

#[derive(Default)]
struct Track {
    segments: Vec<Segment>,
    cursor: Option<u64>,
    gate: Option<u64>,
    running: Option<u64>,
    attempt: u32,
    finished: Option<u64>,
}

impl Track {
    fn push(&mut self, kind: Kind, start_ms: u64, end_ms: u64, failed: bool) {
        if end_ms > start_ms || kind == Kind::Run {
            self.segments.push(Segment {
                kind,
                attempt: if kind == Kind::Run {
                    self.attempt
                } else {
                    self.attempt + 1
                },
                start_ms,
                end_ms,
                open: false,
                failed,
            });
        }
    }
}

pub fn build(plan: &Value, records: &[Record], now_ms: Option<u64>) -> Result<Timeline, String> {
    let mut sched = RouteScheduler::new(plan).map_err(|e| e.join("; "))?;
    let origin = records.first().map_or(0, |r| r.at_unix_ms);
    let last = records.last().map_or(0, |r| r.at_unix_ms);
    let end = now_ms.map_or(last, |n| n.max(last)).saturating_sub(origin);
    let keys: Vec<String> = plan["stops"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|s| s["key"].as_str().map(str::to_owned))
        .collect();
    let preds = |key: &str| -> Vec<&str> {
        plan["connections"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|e| matches!(e["kind"].as_str(), Some("sequence" | "connection")))
            .filter(|e| e["to"] == key)
            .filter_map(|e| e["from"].as_str())
            .collect()
    };
    let mut tracks: BTreeMap<String, Track> = keys
        .iter()
        .map(|k| {
            let mut t = Track::default();
            if preds(k).is_empty() {
                t.cursor = Some(0);
            }
            (k.clone(), t)
        })
        .collect();
    for (i, r) in records.iter().enumerate() {
        let at = r.at_unix_ms.saturating_sub(origin);
        let before = sched.events().len();
        stop(&mut sched, &r.input).map_err(|e| format!("record {}: {e}", i + 1))?;
        for e in &sched.events()[before..] {
            let Some(key) = e.stop.as_deref() else {
                continue;
            };
            match e.kind {
                EventKind::ApprovalRequested => {
                    if let Some(t) = tracks.get_mut(key) {
                        if t.gate.is_none() {
                            if let Some(c) = t.cursor.take() {
                                t.push(Kind::Queue, c, at, false);
                            }
                            t.gate = Some(at);
                        }
                    }
                }
                EventKind::ApprovalGranted => {
                    if let Some(t) = tracks.get_mut(key) {
                        if let Some(g) = t.gate.take() {
                            t.push(Kind::Gate, g, at, false);
                            t.cursor = Some(at);
                        }
                    }
                }
                EventKind::Started => {
                    if let Some(t) = tracks.get_mut(key) {
                        if let Some(g) = t.gate.take() {
                            t.push(Kind::Gate, g, at, false);
                        } else if let Some(c) = t.cursor.take() {
                            t.push(Kind::Queue, c, at, false);
                        }
                        t.attempt += 1;
                        t.running = Some(at);
                    }
                }
                EventKind::Finished => {
                    let failed = e.reason_code == "failed";
                    if let Some(t) = tracks.get_mut(key) {
                        if let Some(s) = t.running.take() {
                            t.push(Kind::Run, s, at, failed);
                        }
                        t.finished = Some(at);
                    }
                    if !failed {
                        for (k, t) in &mut tracks {
                            if t.cursor.is_none()
                                && t.gate.is_none()
                                && t.running.is_none()
                                && preds(k).contains(&key)
                            {
                                t.cursor = Some(at);
                            }
                        }
                    }
                }
                EventKind::Rerun => {
                    let again: Vec<&str> = e.detail["stops"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    for k in &again {
                        let waits = preds(k).iter().any(|p| again.contains(p));
                        if let Some(t) = tracks.get_mut(*k) {
                            t.cursor = (!waits).then_some(at);
                            t.gate = None;
                            t.finished = None;
                        }
                    }
                }
                EventKind::Skipped => {
                    if let Some(t) = tracks.get_mut(key) {
                        t.cursor = None;
                        t.gate = None;
                    }
                }
                _ => {}
            }
        }
    }
    for (key, t) in &mut tracks {
        let status = sched.status(key);
        if let Some(g) = t.gate.take() {
            if matches!(status, Some(Status::WaitingApproval)) {
                t.push(Kind::Gate, g, end, false);
                if let Some(s) = t.segments.last_mut() {
                    s.open = true;
                }
            }
        } else if let Some(s) = t.running.take() {
            t.push(Kind::Run, s, end, false);
            if let Some(s) = t.segments.last_mut() {
                s.open = true;
            }
        } else if let Some(c) = t.cursor.take() {
            if matches!(status, Some(Status::Pending | Status::Ready)) {
                t.push(Kind::Queue, c, end, false);
                if let Some(s) = t.segments.last_mut() {
                    s.open = true;
                }
            }
        }
    }
    let mut critical: Vec<&str> = Vec::new();
    let last_done = keys
        .iter()
        .filter_map(|k| tracks[k].finished.map(|f| (f, k.as_str())))
        .max_by_key(|(f, _)| *f);
    let mut at = last_done.map(|(_, k)| k);
    while let Some(k) = at {
        if critical.contains(&k) {
            break;
        }
        critical.push(k);
        at = preds(k)
            .into_iter()
            .filter_map(|p| tracks.get(p).and_then(|t| t.finished).map(|f| (f, p)))
            .max_by_key(|(f, _)| *f)
            .map(|(_, p)| p);
    }
    let mut connections: Vec<(u64, i32)> = Vec::new();
    for t in tracks.values() {
        for s in t.segments.iter().filter(|s| s.kind == Kind::Run) {
            connections.push((s.start_ms, 1));
            connections.push((s.end_ms, -1));
        }
    }
    connections.sort_by_key(|&(at, d)| (at, d));
    let (mut now, mut parallel) = (0i32, 0i32);
    for (_, d) in connections {
        now += d;
        parallel = parallel.max(now);
    }
    let stop_ms = tracks
        .values()
        .flat_map(|t| &t.segments)
        .filter(|s| s.kind == Kind::Run)
        .map(|s| s.end_ms.saturating_sub(s.start_ms))
        .sum();
    let widest = super::distribution::distribution(plan)["widest_level"]["stops"]
        .as_u64()
        .unwrap_or(0) as u32;
    let rows = keys
        .iter()
        .map(|k| Row {
            stop: k.clone(),
            critical: critical.contains(&k.as_str()),
            segments: tracks.remove(k).map(|t| t.segments).unwrap_or_default(),
            telemetry: None,
        })
        .collect();
    Ok(Timeline {
        rows,
        totals: Totals {
            wall_ms: end,
            stop_ms,
            parallel: parallel.max(0) as u32,
            widest,
        },
    })
}

pub fn load(root: &Path, journey_id: &str, now_ms: Option<u64>) -> Option<Timeline> {
    let id = Uuid::parse_str(journey_id).ok()?;
    let seen = peek(root, id).ok()?;
    let text = fs::read(root.join(id.to_string()).join("plan.json")).ok()?;
    let plan: Value = serde_json::from_slice(&text).ok()?;
    build(&plan, &seen.records, now_ms.filter(|_| seen.live)).ok()
}
