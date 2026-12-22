use std::sync::Arc;

use busfactory_core::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use tokio::sync::mpsc;

use crate::telemetry::{gb, line, Deletion, Filter, Kind, Planned, Row, Telemetry};
use crate::telemetry_host::{
    default_hosts, hosts_from_env, move_worktree, now_ms, scan, Host, HostRemover, Runner,
};

const KINDS: [Kind; 6] = [
    Kind::File,
    Kind::Dir,
    Kind::Worktree,
    Kind::DockerVolume,
    Kind::DockerImage,
    Kind::DockerContainer,
];

#[derive(Debug)]
pub enum Effect {
    Close,
    Scan,
    ResetBaseline,
    Delete {
        snapshot: Box<Telemetry>,
        plan: Vec<Planned>,
        include_in_flight: bool,
    },
    Move {
        host: String,
        path: String,
    },
}

#[derive(Debug)]
pub enum Update {
    Scanned(Vec<Row>),
    Baselined(Vec<Row>),
    Emptied(Vec<String>),
    Deleted(Box<Telemetry>),
    Moved {
        host: String,
        path: String,
        result: Result<String, String>,
    },
    Failed(String),
}

#[derive(Default)]
pub struct TelemetryScreen {
    pub t: Telemetry,
    pub filter: Filter,
    pub cursor: usize,
    pub plan: Option<Vec<Planned>>,
    pub plan_cursor: usize,
    pub include_in_flight: bool,
    pub status: String,
    pub busy: bool,
    pub now_ms: u64,
    rev: u64,
}

impl TelemetryScreen {
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn tick(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    fn at_cursor(&self) -> Option<&Row> {
        let rows = self.t.visible(&self.filter, self.now_ms);
        rows.get(self.cursor.min(rows.len().saturating_sub(1)))
            .copied()
    }

    fn visible_keys(&self) -> Vec<(String, String)> {
        self.t
            .visible(&self.filter, self.now_ms)
            .iter()
            .map(|r| (r.host.clone(), r.path.clone()))
            .collect()
    }

    fn replan(&mut self) {
        let plan = self.t.dry_run(self.now_ms, self.include_in_flight);
        let total: u64 = plan.iter().map(|p| p.bytes).sum();
        self.status = format!("dry run: {} rows, {}", plan.len(), gb(total));
        self.plan = Some(plan);
        self.plan_cursor = 0;
    }

    fn begin(&mut self, what: &str) {
        self.busy = true;
        self.status = what.to_owned();
    }

    pub fn apply(&mut self, update: Update) {
        self.rev += 1;
        self.busy = false;
        match update {
            Update::Scanned(rows) => {
                let mut hosts: Vec<String> = rows.iter().map(|r| r.host.clone()).collect();
                hosts.sort();
                hosts.dedup();
                self.t.sync(&hosts, rows);
                self.status = format!("{} net new rows", self.t.rows.len());
            }
            Update::Baselined(rows) => {
                self.t.reset_baseline(&rows);
                self.status = format!("baseline reset at {} rows", rows.len());
            }
            Update::Deleted(t) => {
                let before = self.t.log.len();
                self.t = *t;
                let removed = self.t.log.len().saturating_sub(before);
                let failed = self.t.rows.iter().filter(|r| r.error.is_some()).count();
                self.plan = None;
                self.status = format!("removed {removed}, {failed} failed");
            }
            Update::Moved { host, path, result } => match result {
                Ok(dest) => {
                    if let Some(at) = self
                        .t
                        .rows
                        .iter()
                        .position(|r| r.host == host && r.path == path)
                    {
                        let gone = self.t.rows.remove(at);
                        self.t.log.push(Deletion {
                            host: gone.host,
                            path: gone.path,
                            bytes: gone.bytes,
                            at_ms: self.now_ms,
                        });
                    }
                    self.status = format!("moved to {dest}");
                }
                Err(e) => {
                    if let Some(r) = self
                        .t
                        .rows
                        .iter_mut()
                        .find(|r| r.host == host && r.path == path)
                    {
                        r.error = Some(e.clone());
                    }
                    self.status = e;
                }
            },
            Update::Emptied(hosts) => {
                self.t.sync(&hosts, Vec::new());
                self.status = format!("{} net new rows", self.t.rows.len());
            }
            Update::Failed(why) => self.status = why,
        }
        let shown = self.t.visible(&self.filter, self.now_ms).len();
        self.cursor = self.cursor.min(shown.saturating_sub(1));
    }

    pub fn key(&mut self, ev: KeyEvent) -> Option<Effect> {
        self.rev += 1;
        if ev.ctrl || ev.alt {
            return None;
        }
        if self.busy {
            return matches!(ev.code, KeyCode::Char('q') | KeyCode::Esc).then_some(Effect::Close);
        }
        if self.plan.is_some() {
            return self.plan_key(ev.code);
        }
        let shown = self.t.visible(&self.filter, self.now_ms).len();
        match ev.code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.cursor = (self.cursor + 1).min(shown.saturating_sub(1));
            }
            KeyCode::Char(' ') => {
                if let Some(r) = self.at_cursor() {
                    let (key, retained) = ((r.host.clone(), r.path.clone()), r.retained);
                    self.t.set_retained(&[key], !retained);
                }
            }
            KeyCode::Char('a') => {
                let keys = self.visible_keys();
                self.t.set_retained(&keys, true);
            }
            KeyCode::Char('u') => {
                let keys = self.visible_keys();
                self.t.set_retained(&keys, false);
            }
            KeyCode::Char('s') => {
                self.begin("scanning");
                return Some(Effect::Scan);
            }
            KeyCode::Char('b') => {
                self.begin("resetting the baseline");
                return Some(Effect::ResetBaseline);
            }
            KeyCode::Char('h') => {
                let mut hosts: Vec<String> = self.t.rows.iter().map(|r| r.host.clone()).collect();
                hosts.sort();
                hosts.dedup();
                self.filter.host = match &self.filter.host {
                    None => hosts.first().cloned(),
                    Some(h) => hosts
                        .iter()
                        .position(|x| x == h)
                        .and_then(|i| hosts.get(i + 1).cloned()),
                };
                self.cursor = 0;
            }
            KeyCode::Char('t') => {
                self.filter.kind = match self.filter.kind {
                    None => Some(KINDS[0]),
                    Some(k) => KINDS
                        .iter()
                        .position(|x| *x == k)
                        .and_then(|i| KINDS.get(i + 1).copied()),
                };
                self.cursor = 0;
            }
            KeyCode::Char('S') => {
                let mut sessions: Vec<String> = self
                    .t
                    .rows
                    .iter()
                    .filter_map(|r| r.session.clone())
                    .collect();
                sessions.sort();
                sessions.dedup();
                self.filter.session = match &self.filter.session {
                    None => sessions.first().cloned(),
                    Some(s) => sessions
                        .iter()
                        .position(|x| x == s)
                        .and_then(|i| sessions.get(i + 1).cloned()),
                };
                self.cursor = 0;
            }
            KeyCode::Char('d') => self.replan(),
            KeyCode::Char('m') => {
                let now = self.now_ms;
                match self.at_cursor() {
                    Some(r) if r.kind != Kind::Worktree => {
                        self.status = "m moves a worktree: put the cursor on one".into();
                    }
                    Some(r) if r.in_flight(now) => {
                        self.status = "that worktree is in flight, not moving it".into();
                    }
                    Some(r) => {
                        let effect = Effect::Move {
                            host: r.host.clone(),
                            path: r.path.clone(),
                        };
                        self.begin("moving the worktree to the NAS share");
                        return Some(effect);
                    }
                    None => {}
                }
            }
            KeyCode::Char('q') | KeyCode::Esc => return Some(Effect::Close),
            _ => {}
        }
        None
    }

    fn plan_key(&mut self, code: KeyCode) -> Option<Effect> {
        let last = self.plan.as_ref().map_or(0, |p| p.len().saturating_sub(1));
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.plan_cursor = self.plan_cursor.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.plan_cursor = (self.plan_cursor + 1).min(last)
            }
            KeyCode::PageUp => self.plan_cursor = self.plan_cursor.saturating_sub(10),
            KeyCode::PageDown => self.plan_cursor = (self.plan_cursor + 10).min(last),
            KeyCode::Char('y') | KeyCode::Enter => {
                let plan = self.plan.clone().filter(|p| !p.is_empty())?;
                self.plan = None;
                self.begin("deleting");
                return Some(Effect::Delete {
                    snapshot: Box::new(self.t.clone()),
                    plan,
                    include_in_flight: self.include_in_flight,
                });
            }
            KeyCode::Char('o') => {
                self.include_in_flight = !self.include_in_flight;
                self.replan();
            }
            KeyCode::Char('n') | KeyCode::Char('q') | KeyCode::Esc => {
                self.plan = None;
                self.include_in_flight = false;
                self.status = "dry run cancelled, nothing was removed".into();
            }
            _ => {}
        }
        None
    }
}

pub fn render(buf: &mut Buffer, full: Rect, s: &TelemetryScreen) {
    Clear.render(full, buf);
    let plain = Style::default();
    let mut lines: Vec<(String, Style)> = Vec::new();
    let mut put = |_: &mut Buffer, text: String, style: Style| lines.push((text, style));
    let filter = format!(
        "host {} kind {}",
        s.filter.host.as_deref().unwrap_or("all"),
        s.filter.kind.map_or("all".to_owned(), |k| format!("{k:?}"))
    );
    put(
        buf,
        format!("Telemetry: net new files and dirs ({filter})"),
        plain,
    );
    let totals: Vec<String> =
        s.t.totals()
            .iter()
            .map(|(h, b)| format!("{h} {}", gb(*b)))
            .collect();
    put(buf, format!("Totals: {}", totals.join("  ")), plain);
    let reserved = 3;
    let room = (full.height as usize).saturating_sub(2 + reserved);
    match &s.plan {
        Some(plan) => {
            let total: u64 = plan.iter().map(|p| p.bytes).sum();
            put(
                buf,
                format!(
                    "Dry run: {} rows, {} would be removed. Nothing is removed yet.",
                    plan.len(),
                    gb(total)
                ),
                Style::default().add_modifier(Modifier::BOLD),
            );
            let window = room.saturating_sub(2);
            let start = if s.plan_cursor < window {
                0
            } else {
                s.plan_cursor + 1 - window
            };
            for (i, p) in plan.iter().enumerate().skip(start).take(window) {
                let mark = if i == s.plan_cursor { "> " } else { "  " };
                let style = if i == s.plan_cursor {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    plain
                };
                put(
                    buf,
                    format!("{mark}{} {} {}", p.host, gb(p.bytes), p.path),
                    style,
                );
            }
            put(
                buf,
                format!("row {} of {}", s.plan_cursor + 1, plan.len()),
                plain,
            );
            let note = if s.include_in_flight {
                "in flight rows included"
            } else {
                "in flight rows skipped"
            };
            put(
                buf,
                format!(
                    "{note}. y to delete  o toggle in flight  up/down/page scroll  esc to cancel"
                ),
                plain,
            );
        }
        None => {
            let rows = s.t.visible(&s.filter, s.now_ms);
            if rows.is_empty() {
                put(
                    buf,
                    "No rows. Press s to scan, b to set the baseline.".into(),
                    plain,
                );
            }
            let start = s.cursor.saturating_sub(room.saturating_sub(1));
            for (i, r) in rows.iter().enumerate().skip(start).take(room) {
                let mark = if i == s.cursor { "> " } else { "  " };
                let style = if i == s.cursor {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    plain
                };
                put(buf, format!("{mark}{}", line(r, s.now_ms)), style);
            }
        }
    }
    let footer = [
        s.status.clone(),
        "space retain  a all  u none  d dry run  m move worktree  s scan  b baseline  h host  t kind  S session  q close".to_owned(),
    ];
    for (i, (text, style)) in lines.into_iter().enumerate() {
        if i + 2 < full.height as usize {
            buf.set_stringn(full.x, full.y + i as u16, text, full.width as usize, style);
        }
    }
    for (i, text) in footer.into_iter().enumerate() {
        if let Some(row) = (full.height as usize).checked_sub(2 - i) {
            buf.set_stringn(
                full.x,
                full.y + row as u16,
                text,
                full.width as usize,
                plain,
            );
        }
    }
}

pub fn configured_hosts() -> Vec<Host> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut hosts = default_hosts(&home);
    if let Ok(spec) = std::env::var("BUSFACTORY_TELEMETRY_SSH") {
        hosts.extend(hosts_from_env(&spec));
    }
    hosts
}

pub fn baseline_file() -> Option<std::path::PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/state"))
        })?;
    Some(state.join("busfactory/telemetry-baseline.tsv"))
}

pub fn own_sessions(project: Option<&std::path::Path>) -> Vec<(String, String)> {
    std::env::current_dir()
        .ok()
        .into_iter()
        .chain(project.map(std::path::Path::to_path_buf))
        .map(|p| {
            (
                format!("busfactory:{}", std::process::id()),
                p.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

pub struct Link {
    pub updates: mpsc::UnboundedReceiver<Update>,
    requests: mpsc::UnboundedSender<Effect>,
}

impl Link {
    pub fn send(&self, effect: Effect) {
        let _ = self.requests.send(effect);
    }
}

fn scan_all(
    hosts: &[Host],
    runner: &dyn Runner,
    cwds: &[(String, String)],
) -> (Vec<Row>, Vec<(String, String)>, Vec<String>) {
    let now = now_ms();
    let (mut rows, mut errors, mut ok) = (Vec::new(), Vec::new(), Vec::new());
    for h in hosts {
        match scan(h, runner, now, cwds) {
            Ok(r) => {
                ok.push(h.name.clone());
                rows.extend(r);
            }
            Err(e) => errors.push((h.name.clone(), e)),
        }
    }
    (rows, errors, ok)
}

fn act(
    effect: Effect,
    hosts: &[Host],
    runner: &dyn Runner,
    cwds: &[(String, String)],
) -> Vec<Update> {
    match effect {
        Effect::Close => Vec::new(),
        Effect::Scan | Effect::ResetBaseline => {
            let baseline = matches!(effect, Effect::ResetBaseline);
            let (rows, errors, ok) = scan_all(hosts, runner, cwds);
            let mut out = Vec::new();
            if !ok.is_empty() || errors.is_empty() {
                let empty: Vec<String> = ok
                    .iter()
                    .filter(|h| !rows.iter().any(|r| &r.host == *h))
                    .cloned()
                    .collect();
                out.push(if baseline {
                    Update::Baselined(rows)
                } else {
                    Update::Scanned(rows)
                });
                if !baseline && !empty.is_empty() {
                    out.push(Update::Emptied(empty));
                }
            }
            if !errors.is_empty() {
                let said: Vec<String> = errors.iter().map(|(h, e)| format!("{h}: {e}")).collect();
                out.push(Update::Failed(said.join("; ")));
            }
            out
        }
        Effect::Delete {
            snapshot,
            plan,
            include_in_flight,
        } => {
            let mut t = *snapshot;
            let (rows, errors, ok) = scan_all(hosts, runner, cwds);
            t.sync(&ok, rows);
            let unchecked = |host: &str| errors.iter().find(|(h, _)| h == host).map(|(_, e)| e);
            for r in &mut t.rows {
                if plan.iter().any(|p| p.host == r.host && p.path == r.path) {
                    if let Some(e) = unchecked(&r.host) {
                        r.error = Some(format!("not re-checked before removal: {e}"));
                    }
                }
            }
            let plan: Vec<Planned> = plan
                .into_iter()
                .filter(|p| unchecked(&p.host).is_none())
                .collect();
            let mut remover = HostRemover { hosts, runner };
            t.delete_pass(&plan, now_ms(), include_in_flight, &mut remover);
            vec![Update::Deleted(Box::new(t))]
        }
        Effect::Move { host, path } => {
            let found = (
                hosts.iter().find(|h| h.name == host && h.ssh.is_none()),
                hosts.iter().find(|h| h.name == "nas" && h.ssh.is_some()),
            );
            let result = match found {
                (Some(local), Some(nas)) => {
                    let row = Row {
                        host: host.clone(),
                        path: path.clone(),
                        kind: Kind::Worktree,
                        bytes: 0,
                        created_ms: 0,
                        touched_ms: 0,
                        session: None,
                        session_cwd: false,
                        container_in_use: false,
                        retained: false,
                        error: None,
                    };
                    let mut remover = HostRemover { hosts, runner };
                    move_worktree(&row, local, nas, runner, &mut remover).map(|m| m.dest)
                }
                (None, _) => Err(format!("{host} is not a local host")),
                (_, None) => Err("no nas host is set up".to_owned()),
            };
            vec![Update::Moved { host, path, result }]
        }
    }
}

pub fn spawn(hosts: Vec<Host>, runner: Arc<dyn Runner>, cwds: Vec<(String, String)>) -> Link {
    let (updates_tx, updates) = mpsc::unbounded_channel();
    let (requests, mut requests_rx) = mpsc::unbounded_channel::<Effect>();
    let (hosts, cwds) = (Arc::new(hosts), Arc::new(cwds));
    tokio::spawn(async move {
        while let Some(effect) = requests_rx.recv().await {
            let (hosts, runner, cwds) = (hosts.clone(), runner.clone(), cwds.clone());
            let said = tokio::task::spawn_blocking(move || act(effect, &hosts, &*runner, &cwds))
                .await
                .unwrap_or_else(|e| vec![Update::Failed(e.to_string())]);
            for u in said {
                if updates_tx.send(u).is_err() {
                    return;
                }
            }
        }
    });
    Link { updates, requests }
}
