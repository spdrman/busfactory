use std::collections::BTreeMap;

use serde_json::Value;

use super::distribution::{lanes, shape};
use super::durable::{Input, Peek};
use super::sched::EventKind;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub journeys: u64,
    pub finished: u64,
    pub millis: u64,
    pub reruns: u64,
    pub moved: bool,
    pub attached: bool,
    pub tool_calls: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub stop: String,
    pub group: Option<usize>,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub session: String,
    pub capacity: u64,
    pub in_use: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matrix {
    pub name: String,
    pub state: String,
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    pub groups: Vec<String>,
    pub pool: Vec<Slot>,
}

struct Attempt {
    column: usize,
    started: u64,
    ended: Option<u64>,
    moved: bool,
    driver: String,
    attached: bool,
    report: Option<Value>,
}

pub fn routing(
    plan: &Value,
    peek: &Peek,
    sessions: &BTreeMap<String, String>,
    pool: &[Value],
    queue: &[Value],
    reports: &[Value],
) -> Matrix {
    let stops = plan["stops"].as_array().map_or(&[][..], Vec::as_slice);
    let planned = |key: &str| stops.iter().find(|s| s["key"] == key);
    let mut columns: Vec<String> = Vec::new();
    let mut attempts: BTreeMap<String, Vec<Attempt>> = BTreeMap::new();
    let events = peek.route_scheduler.events();
    let mut seen = 0;
    for record in &peek.records {
        for event in events
            .iter()
            .filter(|e| e.seq > seen && e.seq <= record.events && e.kind == EventKind::Started)
        {
            let Some(key) = event.stop.as_deref() else {
                continue;
            };
            let stop = planned(key).unwrap_or(&Value::Null);
            let driver = stop["driver"].as_str().unwrap_or("?");
            let model = stop["model"]
                .as_str()
                .or_else(|| plan["drivers"][driver]["model"].as_str())
                .filter(|m| !m.is_empty())
                .unwrap_or("unset");
            let runtime = event.detail["decision"]["selected_runtime"]
                .as_str()
                .or_else(|| stop["runtime"].as_str())
                .unwrap_or("?");
            let mut label = format!("{driver} · {model} · {runtime}");
            if let Some(session) = sessions.get(key).filter(|_| runtime == "attached") {
                label = format!("{label} @{session}");
            }
            let column = columns.iter().position(|c| *c == label).unwrap_or_else(|| {
                columns.push(label);
                columns.len() - 1
            });
            attempts.entry(key.to_owned()).or_default().push(Attempt {
                column,
                started: record.at_unix_ms,
                ended: None,
                moved: stop["runtime"].as_str().is_some_and(|r| r != runtime),
                driver: driver.to_owned(),
                attached: runtime == "attached",
                report: None,
            });
        }
        seen = record.events;
        if let Input::Report { stop, .. } = &record.input {
            if let Some(open) = attempts
                .get_mut(stop)
                .and_then(|all| all.iter_mut().rev().find(|a| a.ended.is_none()))
            {
                open.ended = Some(record.at_unix_ms);
            }
        }
    }

    let mut unclaimed: Vec<&Value> = reports.iter().collect();
    let mut order: Vec<(u64, String, usize)> = attempts
        .iter()
        .flat_map(|(key, all)| {
            all.iter()
                .enumerate()
                .filter(|(_, a)| a.attached)
                .map(|(i, a)| (a.started, key.clone(), i))
        })
        .collect();
    order.sort();
    let route = plan["route"]["name"].as_str().unwrap_or_default();
    for (_, key, i) in order {
        let Some(attempt) = attempts.get_mut(&key).and_then(|all| all.get_mut(i)) else {
            continue;
        };
        attempt.report =
            crate::attach::pick_report(&mut unclaimed, route, &key, &attempt.driver).cloned();
    }

    let keys = shape(plan).0;
    let groups_of = lanes(plan);
    let group_of = |key: &str| {
        let at = keys.iter().position(|k| *k == key)?;
        groups_of
            .iter()
            .position(|g| g.iter().flatten().any(|&i| i == at))
    };
    let rows = peek
        .route_scheduler
        .stops()
        .map(|(key, _)| {
            let mut cells = vec![Cell::default(); columns.len()];
            for a in attempts.get(key).map_or(&[][..], Vec::as_slice) {
                let cell = &mut cells[a.column];
                cell.journeys += 1;
                cell.reruns += u64::from(cell.journeys > 1);
                cell.moved |= a.moved;
                if a.attached {
                    let first = !cell.attached;
                    cell.attached = true;
                    let report = a.report.as_ref();
                    let calls = report.and_then(|r| r["tool_calls"].as_u64());
                    let tokens = report.map(|r| &r["tokens"]);
                    cell.tool_calls = add(first, cell.tool_calls, calls);
                    cell.input_tokens = add(
                        first,
                        cell.input_tokens,
                        tokens.and_then(|t| t["input"].as_u64()),
                    );
                    cell.output_tokens = add(
                        first,
                        cell.output_tokens,
                        tokens.and_then(|t| t["output"].as_u64()),
                    );
                }
                if let Some(end) = a.ended {
                    cell.finished += 1;
                    cell.millis += end.saturating_sub(a.started);
                }
            }
            Row {
                stop: key.to_owned(),
                group: group_of(key),
                cells,
            }
        })
        .collect();
    let groups = groups_of
        .iter()
        .map(|g| {
            let all: Vec<usize> = g.iter().flatten().copied().collect();
            format!(
                "{} to {}: {} stops",
                keys[all[0]],
                keys[*g[g.len() - 1].last().unwrap_or(&all[0])],
                all.len()
            )
        })
        .collect();
    let running = |session: &str| {
        queue
            .iter()
            .filter(|q| q["state"] == "running" && q["session"] == session)
            .count() as u64
    };
    let pool = pool
        .iter()
        .filter_map(|s| {
            let session = s["name"].as_str()?;
            Some(Slot {
                session: session.to_owned(),
                capacity: s["capacity"].as_u64().unwrap_or(1),
                in_use: running(session),
            })
        })
        .collect();
    Matrix {
        name: plan["route"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        state: serde_json::to_value(peek.route_scheduler.state())
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        columns,
        rows,
        groups,
        pool,
    }
}

fn add(first: bool, sum: Option<u64>, more: Option<u64>) -> Option<u64> {
    if first {
        more
    } else {
        sum.zip(more).map(|(a, b)| a.saturating_add(b))
    }
}

fn telemetry(cell: &Cell) -> String {
    if !cell.attached {
        return "tokens not reported, cost not reported".to_owned();
    }
    let calls = cell
        .tool_calls
        .map_or("tool calls not reported".to_owned(), |n| {
            format!("tool calls {n}")
        });
    let tokens = match (cell.input_tokens, cell.output_tokens) {
        (None, None) => "tokens not reported".to_owned(),
        (i, o) => format!(
            "tokens {}, {}",
            i.map_or("input not reported".to_owned(), |n| format!("{n} in")),
            o.map_or("output not reported".to_owned(), |n| format!("{n} out"))
        ),
    };
    format!("{calls}, {tokens}, cost not reported")
}

fn spent(millis: u64) -> String {
    match millis {
        0..=999 => "under 1s".to_owned(),
        1000..=59_999 => format!("{}s", millis / 1000),
        _ => format!("{}m{:02}s", millis / 60_000, millis / 1000 % 60),
    }
}

impl Matrix {
    pub fn render(&self, expanded: bool) -> Vec<String> {
        let mut out = vec![format!("placement matrix: {} ({})", self.name, self.state)];
        let mut shown = std::collections::BTreeSet::new();
        for row in &self.rows {
            let line = |label: String, cells: Vec<Cell>, out: &mut Vec<String>| {
                out.push(label);
                for (column, cell) in self.columns.iter().zip(&cells) {
                    if cell.journeys == 0 {
                        continue;
                    }
                    let time = if cell.finished == 0 {
                        "running".to_owned()
                    } else {
                        spent(cell.millis)
                    };
                    let mut text = format!("  {column}: {}x, {time}", cell.journeys);
                    if cell.reruns > 0 {
                        text.push_str(&format!(", {} rerun", cell.reruns));
                    }
                    if cell.moved {
                        text.push_str(", ~ routed");
                    }
                    out.push(text);
                    out.push(format!("    {}", telemetry(cell)));
                }
            };
            match row.group {
                Some(g) if !expanded => {
                    if !shown.insert(g) {
                        continue;
                    }
                    let mut cells = vec![Cell::default(); self.columns.len()];
                    let members = self.rows.iter().filter(|r| r.group == Some(g));
                    let mut count = 0;
                    for member in members {
                        count += 1;
                        for (sum, cell) in cells.iter_mut().zip(&member.cells) {
                            sum.journeys += cell.journeys;
                            sum.finished += cell.finished;
                            sum.millis += cell.millis;
                            sum.reruns += cell.reruns;
                            sum.moved |= cell.moved;
                            if cell.attached {
                                let first = !sum.attached;
                                sum.attached = true;
                                sum.tool_calls = add(first, sum.tool_calls, cell.tool_calls);
                                sum.input_tokens = add(first, sum.input_tokens, cell.input_tokens);
                                sum.output_tokens =
                                    add(first, sum.output_tokens, cell.output_tokens);
                            }
                        }
                    }
                    let label = format!("{} ({count} rows, Ctrl+O opens)", self.groups[g]);
                    line(label, cells, &mut out);
                }
                _ => line(row.stop.clone(), row.cells.clone(), &mut out),
            }
        }
        if !self.pool.is_empty() {
            let slots: Vec<String> = self
                .pool
                .iter()
                .map(|s| format!("{} {}/{} in use", s.session, s.in_use, s.capacity))
                .collect();
            out.push(format!("pool: {}", slots.join(", ")));
        }
        out
    }
}
