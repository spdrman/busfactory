use std::collections::{BTreeMap, BTreeSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Worktree,
    DockerVolume,
    DockerImage,
    DockerContainer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub host: String,
    pub path: String,
    pub kind: Kind,
    pub bytes: u64,
    pub created_ms: u64,
    pub touched_ms: u64,
    pub session: Option<String>,
    pub session_cwd: bool,
    pub container_in_use: bool,
    pub retained: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub host: Option<String>,
    pub kind: Option<Kind>,
    pub min_age_ms: Option<u64>,
    pub session: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub host: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deletion {
    pub host: String,
    pub path: String,
    pub bytes: u64,
    pub at_ms: u64,
}

pub trait Remover {
    fn remove(&mut self, host: &str, path: &str, kind: Kind) -> Result<(), String>;
}

#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    pub rows: Vec<Row>,
    pub log: Vec<Deletion>,
    baseline: BTreeSet<(String, String)>,
    kept: BTreeSet<(String, String)>,
}

pub fn plain_path(path: &str) -> bool {
    path.len() > 1
        && path.starts_with('/')
        && !path.contains(['\0', '\n'])
        && path[1..]
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
}

fn safe(kind: Kind, path: &str) -> bool {
    match kind {
        Kind::File | Kind::Dir | Kind::Worktree => plain_path(path),
        _ => !path.is_empty() && !path.contains("..") && !path.contains(char::is_whitespace),
    }
}

impl Row {
    pub fn in_flight(&self, now_ms: u64) -> bool {
        const RECENT_MS: u64 = 3 * 3_600_000;
        self.session_cwd
            || self.container_in_use
            || now_ms.saturating_sub(self.touched_ms) < RECENT_MS
    }
}

impl Telemetry {
    pub fn scan(&mut self, found: Vec<Row>) {
        for row in found {
            let icloud = ["Mobile Documents", "CloudStorage", "iCloud"]
                .iter()
                .any(|m| row.path.contains(m));
            if icloud
                || self
                    .baseline
                    .contains(&(row.host.clone(), row.path.clone()))
            {
                continue;
            }
            match self
                .rows
                .iter_mut()
                .find(|r| r.host == row.host && r.path == row.path)
            {
                Some(old) => {
                    old.bytes = row.bytes;
                    old.touched_ms = row.touched_ms;
                    old.session_cwd = row.session_cwd;
                    old.container_in_use = row.container_in_use;
                    if old.session.is_none() {
                        old.session = row.session;
                    }
                }
                None => {
                    let retained =
                        row.retained || self.kept.contains(&(row.host.clone(), row.path.clone()));
                    self.rows.push(Row { retained, ..row });
                }
            }
        }
    }

    pub fn sync(&mut self, hosts: &[String], found: Vec<Row>) {
        let keys: BTreeSet<(String, String)> = found
            .iter()
            .map(|r| (r.host.clone(), r.path.clone()))
            .collect();
        self.scan(found);
        self.rows.retain(|r| {
            !hosts.contains(&r.host) || keys.contains(&(r.host.clone(), r.path.clone()))
        });
    }

    pub fn baseline_text(&self) -> String {
        self.baseline
            .iter()
            .map(|(h, p)| format!("{h}\t{p}\n"))
            .collect()
    }

    pub fn set_baseline_text(&mut self, text: &str) {
        self.baseline = text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(h, p)| (h.to_owned(), p.to_owned()))
            .collect();
    }

    pub fn reset_baseline(&mut self, found: &[Row]) {
        self.baseline = found
            .iter()
            .map(|r| (r.host.clone(), r.path.clone()))
            .collect();
        self.rows.clear();
    }

    pub fn visible(&self, filter: &Filter, now_ms: u64) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| filter.host.as_ref().is_none_or(|h| *h == r.host))
            .filter(|r| filter.kind.is_none_or(|k| k == r.kind))
            .filter(|r| {
                filter
                    .min_age_ms
                    .is_none_or(|a| now_ms.saturating_sub(r.created_ms) >= a)
            })
            .filter(|r| {
                filter
                    .session
                    .as_ref()
                    .is_none_or(|s| r.session.as_ref() == Some(s))
            })
            .collect();
        rows.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        rows
    }

    pub fn totals(&self) -> BTreeMap<String, u64> {
        let mut totals = BTreeMap::new();
        for r in &self.rows {
            *totals.entry(r.host.clone()).or_insert(0) += r.bytes;
        }
        totals
    }

    pub fn set_retained(&mut self, keys: &[(String, String)], retained: bool) {
        for r in &mut self.rows {
            if keys.iter().any(|(h, p)| *h == r.host && *p == r.path) {
                r.retained = retained;
            }
        }
        for key in keys {
            if retained {
                self.kept.insert(key.clone());
            } else {
                self.kept.remove(key);
            }
        }
    }

    pub fn dry_run(&self, now_ms: u64, include_in_flight: bool) -> Vec<Planned> {
        let mut plan: Vec<Planned> = self
            .rows
            .iter()
            .filter(|r| !r.retained && safe(r.kind, &r.path))
            .filter(|r| include_in_flight || !r.in_flight(now_ms))
            .map(|r| Planned {
                host: r.host.clone(),
                path: r.path.clone(),
                bytes: r.bytes,
            })
            .collect();
        plan.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        plan
    }

    pub fn delete_pass(
        &mut self,
        plan: &[Planned],
        now_ms: u64,
        include_in_flight: bool,
        remover: &mut dyn Remover,
    ) -> usize {
        let mut removed = 0;
        for entry in plan {
            let Some(at) = self
                .rows
                .iter()
                .position(|r| r.host == entry.host && r.path == entry.path)
            else {
                continue;
            };
            let row = &self.rows[at];
            if row.retained
                || !safe(row.kind, &row.path)
                || (!include_in_flight && row.in_flight(now_ms))
            {
                continue;
            }
            match remover.remove(&row.host, &row.path, row.kind) {
                Ok(()) => {
                    let gone = self.rows.remove(at);
                    self.log.push(Deletion {
                        host: gone.host,
                        path: gone.path,
                        bytes: gone.bytes,
                        at_ms: now_ms,
                    });
                    removed += 1;
                }
                Err(e) => self.rows[at].error = Some(e),
            }
        }
        removed
    }
}

pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

pub fn line(r: &Row, now_ms: u64) -> String {
    let mut flags = Vec::new();
    if r.retained {
        flags.push("retained".to_owned());
    }
    if r.in_flight(now_ms) {
        flags.push("in flight".to_owned());
    }
    if let Some(e) = &r.error {
        flags.push(format!("error: {e}"));
    }
    let session = r
        .session
        .as_ref()
        .map_or(String::new(), |s| format!(" [{s}]"));
    format!(
        "{} {:?} {} {}{} {}",
        r.host,
        r.kind,
        gb(r.bytes),
        r.path,
        session,
        flags.join(", ")
    )
}

pub fn render(buf: &mut Buffer, area: Rect, t: &Telemetry, filter: &Filter, now_ms: u64) {
    if area.height == 0 {
        return;
    }
    let totals: Vec<String> = t
        .totals()
        .iter()
        .map(|(h, b)| format!("{h} {}", gb(*b)))
        .collect();
    let head = format!("Telemetry, net new: {}", totals.join("  "));
    buf.set_stringn(
        area.x,
        area.y,
        head,
        area.width as usize,
        ratatui::style::Style::default(),
    );
    for (i, r) in t
        .visible(filter, now_ms)
        .iter()
        .take(area.height as usize - 1)
        .enumerate()
    {
        buf.set_stringn(
            area.x,
            area.y + 1 + i as u16,
            line(r, now_ms),
            area.width as usize,
            ratatui::style::Style::default(),
        );
    }
}
