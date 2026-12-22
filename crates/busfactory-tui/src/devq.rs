//! The devq screen (#421): the pool's workers and its queue, inside the dashboard. [`Devq`] is the
//! reducer and view model: it only sees [`Update`]s and keys and never waits on anything. [`spawn`]
//! is the I/O side, a task that asks a [`DevqClient`] while the screen is open. Every string a pool
//! sends is cleaned before it is drawn, bars show declared reservations (never measured use), and a
//! state is always a word, so nothing depends on colour.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busfactory_core::{KeyCode, KeyEvent};
use busfactory_devq_core::api::{ListQuery, WorkersResponse, MAX_LIST_LIMIT};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::resources::{format_cpu, format_memory};
use busfactory_devq_core::{
    AttemptId, Availability, DevqError, JobId, JobState, JobStatus, WorkerInfo,
};
use busfactory_trace::view::clean;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Clear, Widget};
use tokio::sync::{mpsc, watch};

use crate::devq_detail::{self, Pressed};
pub use crate::devq_detail::{Detail, JobView};
use crate::devq_jobs::{self, Entry, Jobs};
use crate::screens::centred;
use crate::theme::{Interact, Theme};
use crate::widgets::{clip, panel, put};

/// How often the open screen asks the pool again.
pub const REFRESH: Duration = Duration::from_secs(2);
/// Data older than this is called stale, whatever the last call said.
pub const STALE_AFTER_MS: u64 = 10_000;

/// What the loop needs to run the screen: a client of the pool, or why there is none, and whether
/// the dashboard starts on the screen (`busfactory --devq`).
pub struct Setup {
    pub client: Result<Arc<dyn DevqClient>, DevqError>,
    pub open: bool,
}

/// One look at the pool.
#[derive(Clone, Debug)]
pub struct Pool {
    /// Newest first, as the API lists them.
    pub jobs: Vec<JobStatus>,
    /// There are older jobs than the ones listed.
    pub more: bool,
    pub workers: WorkersResponse,
    /// The coordinator's clock when it answered.
    pub observed_at_ms: u64,
}

/// What the I/O side sends the screen.
#[derive(Debug)]
pub enum Update {
    Pool(Result<Pool, DevqError>),
    /// A look at the watched job.
    Job {
        job: JobId,
        generation: u32,
        result: Result<Box<JobView>, DevqError>,
    },
    /// What a cancel or a retry came to.
    Acted(JobId, Result<String, DevqError>),
    Registered(Entry),
    Followed(JobId, Result<Box<JobStatus>, DevqError>),
}

/// What a key asks of the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Leave the screen. Nothing happens to any job.
    Close,
    /// Ask the pool again now.
    Refresh,
    /// Follow this job from its first line, or stop following.
    Watch(Option<(JobId, u32)>),
    Cancel(JobId),
    /// A new attempt; `true` accepts that the previous one may already have had effects.
    Retry(JobId, bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Jobs,
    Workers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    State,
    Worker,
}

/// Which jobs the table lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    All,
    Waiting,
    Running,
    Settled,
}

impl Show {
    fn takes(self, s: JobState) -> bool {
        match self {
            Self::All => true,
            Self::Waiting => waiting(s),
            Self::Running => !waiting(s) && !s.is_settled(),
            Self::Settled => s.is_settled(),
        }
    }
}

/// Accepted, and no worker has it yet.
fn waiting(s: JobState) -> bool {
    matches!(
        s,
        JobState::Staging | JobState::Queued | JobState::Submitted | JobState::PendingCapacity
    )
}

/// The screen's state.
#[derive(Debug, Default)]
pub struct Devq {
    pool: Option<Pool>,
    /// This machine's clock when `pool` arrived.
    received_ms: u64,
    now_ms: u64,
    /// Why the last call failed; the old `pool` stays on screen beside it.
    error: Option<DevqError>,
    focus: Focus,
    /// The selected job, by id, so a refresh cannot move the selection to another one.
    selected: Option<JobId>,
    worker_top: usize,
    sort: Sort,
    show: Show,
    filter: String,
    typing: bool,
    help: bool,
    tip_pinned: bool,
    /// The job that is open, over the lists.
    detail: Option<Detail>,
    watches: u32,
    registered: Jobs,
    cleared: Vec<JobId>,
    /// Goes up with every change, so the draw gate knows the frame is old.
    rev: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Devq {
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn tip_pinned(&self) -> bool {
        self.tip_pinned
    }

    pub fn selected(&self) -> Option<JobId> {
        self.selected
    }

    /// The open job, if one is.
    pub fn detail(&self) -> Option<&Detail> {
        self.detail.as_ref()
    }

    /// The coordinator's clock as of now.
    fn pool_now(&self) -> u64 {
        self.pool.as_ref().map_or(0, |p| p.observed_at_ms)
            + self.now_ms.saturating_sub(self.received_ms)
    }

    /// Moves the clock the ages are measured against.
    pub fn take_cleared(&mut self) -> Vec<JobId> {
        std::mem::take(&mut self.cleared)
    }

    pub fn tick(&mut self, now_ms: u64) {
        // Ages are shown in seconds.
        if now_ms / 1000 != self.now_ms / 1000 {
            self.rev += 1;
        }
        self.now_ms = now_ms;
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Pool(Ok(pool)) => {
                self.pool = Some(pool);
                self.received_ms = self.now_ms;
                self.error = None;
                if self.selected.is_none() {
                    self.selected = self.visible().first().map(|j| j.id);
                }
            }
            Update::Pool(Err(e)) => self.error = Some(e),
            Update::Job {
                job,
                generation,
                result,
            } => {
                let open = self.detail.as_mut();
                if let Some(d) = open.filter(|d| d.job == job && d.generation == generation) {
                    d.apply(result.map(|v| *v));
                }
            }
            Update::Registered(entry) => {
                self.registered.register(entry, self.now_ms);
            }
            Update::Followed(job, result) => {
                let seen = result.map(|s| (s.state, s.reason));
                self.registered.observe(job, seen, self.now_ms);
            }
            Update::Acted(job, result) => {
                if let Some(d) = self.detail.as_mut().filter(|d| d.job == job) {
                    d.acted(result);
                }
            }
        }
        self.rev += 1;
    }

    /// The jobs the table lists, in its order.
    pub fn visible(&self) -> Vec<&JobStatus> {
        let Some(pool) = &self.pool else {
            return Vec::new();
        };
        let needle = self.filter.to_lowercase();
        let mut jobs: Vec<&JobStatus> = pool
            .jobs
            .iter()
            .filter(|j| self.show.takes(j.state))
            .filter(|j| needle.is_empty() || self.haystack(j).to_lowercase().contains(&needle))
            .collect();
        match self.sort {
            Sort::Newest => jobs.sort_by_key(|j| std::cmp::Reverse(j.id)),
            Sort::Oldest => jobs.sort_by_key(|j| j.id),
            Sort::State => jobs.sort_by_key(|j| {
                (
                    JobState::ALL.iter().position(|s| *s == j.state),
                    std::cmp::Reverse(j.id),
                )
            }),
            Sort::Worker => jobs.sort_by_key(|j| (self.worker_name(j), std::cmp::Reverse(j.id))),
        }
        jobs
    }

    /// What the filter matches: everything a person can read in a job's row.
    fn haystack(&self, j: &JobStatus) -> String {
        let r = &j.request;
        format!(
            "{} {} {} {} {} {}",
            j.id,
            j.state.as_str(),
            self.worker_name(j),
            r.project.as_deref().unwrap_or(""),
            r.agent.as_deref().unwrap_or(""),
            r.argv.join(" ")
        )
    }

    fn workers(&self) -> &[WorkerInfo] {
        self.pool.as_ref().map_or(&[], |p| &p.workers.workers)
    }

    /// The host a job is on, the worker's id when the pool does not list it, `-` for none.
    pub(crate) fn worker_name(&self, j: &JobStatus) -> String {
        match &j.attempt.worker_id {
            None => "-".into(),
            Some(id) => clean(
                self.workers()
                    .iter()
                    .find(|w| &w.id == id)
                    .map_or(id, |w| w.display_name()),
                40,
            ),
        }
    }

    /// The connection in words, and whether that is bad news.
    pub fn connection(&self) -> (String, bool) {
        let age = ago(self.now_ms.saturating_sub(self.received_ms));
        match (&self.error, &self.pool) {
            (Some(e), None) => (format!("DISCONNECTED: {}", clean(&e.message, 200)), true),
            (Some(e), Some(_)) => (
                format!(
                    "DISCONNECTED, data from {age} ago: {}",
                    clean(&e.message, 200)
                ),
                true,
            ),
            (None, None) => (
                "connecting: nothing is known about the pool yet".into(),
                false,
            ),
            (None, Some(p)) if !p.workers.backend_healthy => (
                format!(
                    "BACKEND UNHEALTHY, workers may be out of date: {}",
                    clean(
                        p.workers
                            .backend_error
                            .as_deref()
                            .unwrap_or("no reason given"),
                        200
                    )
                ),
                true,
            ),
            (None, Some(_)) if self.now_ms.saturating_sub(self.received_ms) > STALE_AFTER_MS => {
                (format!("STALE: no answer for {age}"), true)
            }
            (None, Some(_)) => (format!("connected, updated {age} ago"), false),
        }
    }

    /// Moves the selection (or scrolls the workers) by `by` rows.
    fn step(&mut self, by: isize) {
        match self.focus {
            Focus::Workers => {
                let last = self.workers().len().saturating_sub(1);
                self.worker_top = self.worker_top.saturating_add_signed(by).min(last);
            }
            Focus::Jobs => {
                let ids: Vec<JobId> = self.visible().iter().map(|j| j.id).collect();
                let at = self.selected.and_then(|s| ids.iter().position(|i| *i == s));
                let to = match at {
                    Some(at) => at
                        .saturating_add_signed(by)
                        .min(ids.len().saturating_sub(1)),
                    None => 0,
                };
                self.selected = ids.get(to).copied();
            }
        }
    }

    pub fn key(&mut self, ev: KeyEvent) -> Option<Effect> {
        const PAGE: isize = 10;
        self.rev += 1;
        if ev.ctrl || ev.alt {
            return None;
        }
        let was_pinned = std::mem::take(&mut self.tip_pinned);
        if ev.code == KeyCode::Char('t') && !self.help && !self.typing && self.detail.is_none() {
            self.tip_pinned = !was_pinned;
            return None;
        }
        if self.help {
            self.help = false;
            return None;
        }
        if let Some(d) = &mut self.detail {
            if ev.code == KeyCode::Char('?') {
                self.help = true;
                return None;
            }
            return match d.key(ev) {
                Pressed::Stay(effect) => effect,
                Pressed::Back => {
                    self.detail = None;
                    Some(Effect::Watch(None))
                }
            };
        }
        if self.typing {
            match ev.code {
                KeyCode::Enter => self.typing = false,
                KeyCode::Esc => {
                    self.typing = false;
                    self.filter.clear();
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) if self.filter.len() < 64 => self.filter.push(c),
                _ => {}
            }
            return None;
        }
        match ev.code {
            KeyCode::Esc if !self.filter.is_empty() => self.filter.clear(),
            KeyCode::Esc | KeyCode::Char('q') => return Some(Effect::Close),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::PageUp => self.step(-PAGE),
            KeyCode::PageDown | KeyCode::Char(' ') => self.step(PAGE),
            KeyCode::Char('g') => self.step(isize::MIN + 1),
            KeyCode::Char('G') => self.step(isize::MAX),
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Focus::Jobs => Focus::Workers,
                    Focus::Workers => Focus::Jobs,
                }
            }
            KeyCode::Char('s') => {
                self.sort = match self.sort {
                    Sort::Newest => Sort::Oldest,
                    Sort::Oldest => Sort::State,
                    Sort::State => Sort::Worker,
                    Sort::Worker => Sort::Newest,
                }
            }
            KeyCode::Char('f') => {
                self.show = match self.show {
                    Show::All => Show::Waiting,
                    Show::Waiting => Show::Running,
                    Show::Running => Show::Settled,
                    Show::Settled => Show::All,
                }
            }
            KeyCode::Char('/') => {
                self.typing = true;
                self.focus = Focus::Jobs;
            }
            KeyCode::Char('?') => self.help = true,
            // Only a job that is selected and listed can be opened, and acted on from there.
            KeyCode::Enter if self.focus == Focus::Jobs => {
                let job = self
                    .visible()
                    .into_iter()
                    .find(|j| Some(j.id) == self.selected)
                    .cloned();
                if let Some(job) = job {
                    self.watches += 1;
                    let watch = (job.id, self.watches);
                    self.detail = Some(Detail::new(job, self.watches));
                    return Some(Effect::Watch(Some(watch)));
                }
            }
            KeyCode::Char('c') => {
                let ended = self.registered.clear_ended();
                self.cleared.extend(ended);
            }
            KeyCode::Char('r') => return Some(Effect::Refresh),
            _ => {}
        }
        None
    }
}

/// `45s`, `3m`, `2h`, `4d`.
pub(crate) fn ago(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// The last 8 digits: the random end of a v7 id, which is what tells two jobs apart.
pub fn short_id(id: JobId) -> String {
    let full = id.to_string();
    full[full.len() - 8..].to_owned()
}

pub(crate) fn state_colour(s: JobState, th: &Theme) -> Color {
    match s {
        JobState::Succeeded => th.ok,
        JobState::Failed
        | JobState::TimedOut
        | JobState::InfrastructureFailed
        | JobState::Unschedulable => th.error,
        JobState::PendingCapacity | JobState::CancelRequested | JobState::OutcomeUnknown => th.warn,
        JobState::Starting | JobState::Running | JobState::Collecting => th.swarm,
        JobState::Cancelled => th.dim_text,
        JobState::Staging | JobState::Queued | JobState::Submitted => th.fg,
    }
}

/// `[████░░░░]` for `part` of `whole`.
fn bar(part: u64, whole: u64, cells: usize) -> String {
    let full = if whole == 0 {
        0
    } else {
        (u128::from(part.min(whole)) * cells as u128).div_ceil(u128::from(whole)) as usize
    };
    format!("[{}{}]", "█".repeat(full), "░".repeat(cells - full))
}

pub(crate) struct Cut {
    pub(crate) rect: Rect,
    pub(crate) text: String,
    pub(crate) focus: bool,
}

pub(crate) struct Lines {
    pub(crate) left: Rect,
    pub(crate) cuts: Vec<Cut>,
}

impl Lines {
    pub(crate) fn new(left: Rect) -> Self {
        Self {
            left,
            cuts: Vec::new(),
        }
    }

    fn cut(&mut self, rect: Rect, text: &str) {
        if rect.width > 0 && text.chars().count() > usize::from(rect.width) {
            self.cuts.push(Cut {
                rect,
                text: text.to_owned(),
                focus: false,
            });
        }
    }

    fn cells(&mut self, buf: &mut Buffer, row: Rect, parts: &[(u16, &str, Style)]) {
        let mut x = 0;
        for (w, s, style) in parts {
            let w = if *w == 0 {
                row.width.saturating_sub(x)
            } else {
                *w
            };
            put(buf, row, x, 0, &clip(s, usize::from(w)), *style);
            let cell = Rect {
                x: row.x.saturating_add(x),
                width: w.min(row.width.saturating_sub(x)),
                ..row
            };
            self.cut(cell, s);
            x = x.saturating_add(w + 1);
        }
    }

    pub(crate) fn next(&mut self) -> Rect {
        let row = Rect {
            height: self.left.height.min(1),
            ..self.left
        };
        self.left.y += row.height;
        self.left.height -= row.height;
        row
    }

    pub(crate) fn line(&mut self, buf: &mut Buffer, text: &str, style: Style) {
        let row = self.next();
        put(buf, row, 0, 0, &clip(text, usize::from(row.width)), style);
        self.cut(row, text);
    }
}

pub(crate) fn render(buf: &mut Buffer, full: Rect, d: &Devq, th: &Theme) -> Vec<Cut> {
    let area = centred(
        full,
        full.width.saturating_sub(4).max(40),
        full.height.saturating_sub(2).max(8),
    );
    Clear.render(area, buf);
    let title = match &d.detail {
        _ if d.help => "devq: keys".to_owned(),
        Some(open) => format!("devq: job {}", short_id(open.job)),
        None => "devq".to_owned(),
    };
    let inner = {
        let i = panel(buf, area, &title, th.swarm, th);
        Rect {
            x: i.x + 1,
            width: i.width.saturating_sub(2),
            ..i
        }
    };
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let foot = 2.min(inner.height);
    let mut body = Lines::new(Rect {
        height: inner.height - foot,
        ..inner
    });
    let mut bottom = Lines::new(Rect {
        y: inner.bottom() - foot,
        height: foot,
        ..inner
    });

    if d.help {
        let help: &[&str] = if d.detail.is_some() {
            &devq_detail::HELP
        } else {
            &HELP
        };
        for l in help {
            body.line(buf, l, fg);
        }
        bottom.line(buf, "", dim);
        bottom.line(buf, "any key closes this help", dim);
        return Vec::new();
    }

    let (said, bad) = match d.detail.as_ref().and_then(Detail::error) {
        Some(e) => (
            format!(
                "DISCONNECTED, showing what arrived: {}",
                clean(&e.message, 200)
            ),
            true,
        ),
        None => d.connection(),
    };
    let style = if bad {
        Style::new().fg(th.error).add_modifier(Modifier::BOLD)
    } else {
        dim
    };
    body.line(buf, &said, style);
    if let Some(open) = &d.detail {
        let worker = open
            .status()
            .map_or_else(|| "-".into(), |s| d.worker_name(s));
        devq_detail::render(buf, &mut body, &mut bottom, open, &worker, d.pool_now(), th);
        body.cuts.append(&mut bottom.cuts);
        return body.cuts;
    }
    devq_jobs::render(buf, &mut body, &d.registered, d.now_ms, th);
    if d.pool.is_some() {
        summary(buf, &mut body, d, th);
        workers(buf, &mut body, d, th);
        jobs(buf, &mut body, d, th);
    }

    bottom.line(buf, "bars are declared reservations, not measured use", dim);
    let keys = if d.typing {
        "type to filter, Enter keeps it, Esc drops it"
    } else if inner.width >= 76 {
        "Enter open  Tab pane  s sort  f show  / filter  r refresh  ? keys  Esc close"
    } else {
        "Enter  Tab  s  f  /  r  ? keys  Esc"
    };
    bottom.line(buf, keys, dim);
    body.cuts.append(&mut bottom.cuts);
    body.cuts
}

const HELP: [&str; 12] = [
    "Enter             open the selected job: output, artifacts, cancel, retry",
    "Up/Down, j/k      move the selection or scroll the workers",
    "PgUp/PgDn, g/G    a page, the first, the last",
    "Tab               switch between workers and jobs",
    "s                 sort: newest, oldest, state, worker",
    "f                 show: all, waiting, running, settled",
    "/                 filter jobs by any word in their row",
    "r                 ask the pool again now",
    "t                 the full text of the selected job's command, again to close",
    "c                 clear the shell jobs that have ended",
    "?                 this help",
    "Esc or q          close the screen; jobs go on",
];

/// Eligible capacity, what is reserved of it, and how many jobs are in each stage.
fn summary(buf: &mut Buffer, body: &mut Lines, d: &Devq, th: &Theme) {
    let fg = Style::new().fg(th.fg);
    let open: Vec<&WorkerInfo> = d
        .workers()
        .iter()
        .filter(|w| w.eligible && w.availability == Availability::Ready)
        .collect();
    let total =
        |f: fn(&WorkerInfo) -> u64| open.iter().map(|w| f(w)).fold(0u64, u64::saturating_add);
    let unknown = open.iter().filter(|w| w.reserved.is_none()).count();
    let mut reserved = format!(
        "reserved on them: {} cpu {}",
        format_cpu(total(|w| w.reserved.map_or(0, |r| r.nano_cpus))),
        format_memory(total(|w| w.reserved.map_or(0, |r| r.memory_bytes))),
    );
    if unknown > 0 {
        reserved.push_str(&format!(" (+ {unknown} unknown)"));
    }
    let eligible = format!(
        "eligible {} cpu {} on {} of {} workers",
        format_cpu(total(|w| w.total.nano_cpus)),
        format_memory(total(|w| w.total.memory_bytes)),
        open.len(),
        d.workers().len(),
    );
    body.line(buf, &eligible, fg);
    body.line(buf, &reserved, fg);
    if let Some(pool) = &d.pool {
        if !pool.workers.degraded.is_empty() {
            let said: Vec<String> = pool
                .workers
                .degraded
                .iter()
                .map(|n| {
                    format!(
                        "{} ({})",
                        clean(&n.hostname, 40),
                        clean(&n.why.join(", "), 80)
                    )
                })
                .collect();
            body.line(
                buf,
                &format!("POOL DEGRADED: {}", said.join("; ")),
                Style::new().fg(th.warn),
            );
        }
    }
    let Some(pool) = &d.pool else { return };
    let count = |show: Show| pool.jobs.iter().filter(|j| show.takes(j.state)).count();
    body.line(
        buf,
        &format!(
            "jobs: {} waiting, {} running, {} settled{}",
            count(Show::Waiting),
            count(Show::Running),
            count(Show::Settled),
            if pool.more {
                " (older jobs not listed)"
            } else {
                ""
            },
        ),
        fg,
    );
}

fn heading(buf: &mut Buffer, body: &mut Lines, focused: bool, text: &str, th: &Theme) {
    let mark = if focused { "> " } else { "  " };
    let style = if focused {
        th.focused()
    } else {
        Style::new().fg(th.fg).add_modifier(Modifier::BOLD)
    };
    body.line(buf, &format!("{mark}{text}"), style);
}

fn workers(buf: &mut Buffer, body: &mut Lines, d: &Devq, th: &Theme) {
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let all = d.workers();
    // The queue is what people watch: workers get a third of what is left, and scroll.
    let room = usize::from(body.left.height / 3).max(2).min(all.len());
    let first = d.worker_top.min(all.len() - room);
    let range = if room < all.len() {
        format!(" {}-{} of {}", first + 1, first + room, all.len())
    } else {
        String::new()
    };
    heading(
        buf,
        body,
        d.focus == Focus::Workers,
        &format!("workers{range}"),
        th,
    );
    if all.is_empty() {
        body.line(buf, "  no workers known", dim);
    }
    let wide = body.left.width >= 90;
    for w in &all[first..first + room] {
        let host = clean(w.display_name(), 200);
        let tail = [
            w.host
                .as_ref()
                .map(|_| format!("[{}]", clean(&w.hostname, 40))),
            w.availability_reason
                .as_ref()
                .map(|r| format!("({})", clean(r, 60))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        let state = match (w.eligible, w.availability) {
            (false, _) => "ineligible",
            (true, Availability::Ready) => "ready",
            (true, Availability::Draining) => "draining",
            (true, Availability::Down) => "down",
            (true, Availability::Unknown) => "unknown",
        };
        let state_style = if state == "ready" {
            Style::new().fg(th.ok)
        } else {
            Style::new().fg(th.warn)
        };
        let (cpu, mem) = match w.reserved {
            Some(r) => (
                format!(
                    "{}/{} cpu",
                    format_cpu(r.nano_cpus),
                    format_cpu(w.total.nano_cpus)
                ),
                format!(
                    "{}/{}",
                    format_memory(r.memory_bytes),
                    format_memory(w.total.memory_bytes)
                ),
            ),
            None => (
                format!("?/{} cpu", format_cpu(w.total.nano_cpus)),
                format!("?/{}", format_memory(w.total.memory_bytes)),
            ),
        };
        let row = body.next();
        if wide {
            let meter = |part: Option<u64>, whole| {
                part.map_or_else(|| "[ unknown  ]".to_owned(), |p| bar(p, whole, 10))
            };
            let cpu_bar = meter(w.reserved.map(|r| r.nano_cpus), w.total.nano_cpus);
            let mem_bar = meter(w.reserved.map(|r| r.memory_bytes), w.total.memory_bytes);
            let arch = format!("{:?}", w.platform.arch).to_lowercase();
            body.cells(
                buf,
                row,
                &[
                    (1, " ", fg),
                    (14, &host, fg),
                    (5, &arch, dim),
                    (10, state, state_style),
                    (12, &cpu_bar, Style::new().fg(th.swarm)),
                    (11, &cpu, fg),
                    (12, &mem_bar, Style::new().fg(th.swarm)),
                    (
                        0,
                        &format!(
                            "{}{}",
                            if tail.is_empty() {
                                format!("{mem} reserved")
                            } else {
                                format!("{mem} reserved {tail}")
                            },
                            why_not(w)
                        ),
                        fg,
                    ),
                ],
            );
        } else {
            let host_w = row.width.saturating_sub(34).clamp(7, 14);
            let state_w = if row.width >= 60 { 10 } else { 8 };
            let cpu = cpu.replace(" cpu", "cpu");
            body.cells(
                buf,
                row,
                &[
                    (1, " ", fg),
                    (host_w, &host, fg),
                    (state_w, state, state_style),
                    (9, &cpu, fg),
                    (0, &format!("{mem} rsvd{}", why_not(w)), fg),
                ],
            );
        }
    }
}

fn why_not(w: &WorkerInfo) -> String {
    if w.eligible || w.ineligible_reasons.is_empty() {
        String::new()
    } else {
        format!("  {}", clean(&w.ineligible_reasons.join("; "), 80))
    }
}

fn jobs(buf: &mut Buffer, body: &mut Lines, d: &Devq, th: &Theme) {
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let list = d.visible();
    let mut title = format!(
        "jobs  sort: {}  show: {}",
        format!("{:?}", d.sort).to_lowercase(),
        format!("{:?}", d.show).to_lowercase()
    );
    if d.typing || !d.filter.is_empty() {
        title.push_str(&format!(
            "  filter: {}{}",
            clean(&d.filter, 64),
            if d.typing { "_" } else { "" }
        ));
    }
    heading(buf, body, d.focus == Focus::Jobs, &title, th);

    let width = body.left.width;
    // (id, state, age, worker, resources, command, reason); 0 columns are left out.
    let (age_w, worker_w, res_w, state_w) = match width {
        100.. => (4, 12, 12, 17),
        70.. => (4, 12, 0, 17),
        _ => (0, 7, 0, 15),
    };
    let columns =
        |body: &mut Lines, buf: &mut Buffer, row: Rect, text: [&str; 7], styles: [Style; 7]| {
            let mut parts: Vec<(u16, &str, Style)> = vec![(1, text[0], styles[0])];
            parts.push((8, text[1], styles[1]));
            parts.push((state_w, text[2], styles[2]));
            if age_w > 0 {
                parts.push((age_w, text[3], styles[3]));
            }
            parts.push((worker_w, text[4], styles[4]));
            if res_w > 0 {
                parts.push((res_w, text[5], styles[5]));
            }
            // The command, and the reason where there is room, take the rest.
            parts.push((0, text[6], styles[6]));
            body.cells(buf, row, &parts);
        };
    let row = body.next();
    columns(
        body,
        buf,
        row,
        [
            " ",
            "job",
            "state",
            "age",
            "worker",
            "cpu/memory",
            "command",
        ],
        [dim; 7],
    );

    // Two lines under the table are the selected job's.
    let room = usize::from(body.left.height.saturating_sub(3));
    let at = d.selected.and_then(|s| list.iter().position(|j| j.id == s));
    let first = at.map_or(0, |at| (at + 1).saturating_sub(room));
    if list.is_empty() {
        body.line(buf, "  no jobs to show", dim);
    }
    let now = d.pool_now();
    for (i, j) in list.iter().enumerate().skip(first).take(room) {
        let row = body.next();
        let selected = at == Some(i);
        let (mark, id) = (if selected { ">" } else { " " }, short_id(j.id));
        let age = ago(now.saturating_sub(j.created_at_ms));
        let worker = d.worker_name(j);
        let r = &j.request.resources;
        let res = format!(
            "{} {}",
            format_cpu(r.nano_cpus),
            format_memory(r.memory_bytes)
        );
        let argv = j.request.argv.join(" ");
        let full_command = clean(&argv, 4000);
        let mut command = clean(&argv, 200);
        if res_w > 0 {
            if let Some(reason) = &j.reason {
                command = format!("{:<24} ({})", clip(&command, 24), clean(reason, 120));
            }
        }
        let mut styles = [fg; 7];
        styles[2] = Style::new().fg(state_colour(j.state, th));
        let before = body.cuts.len();
        columns(
            body,
            buf,
            row,
            [mark, &id, j.state.as_str(), &age, &worker, &res, &command],
            styles,
        );
        if let Some(last) = body.cuts.last_mut().filter(|c| c.text == command) {
            last.text = full_command;
            if let (true, Some(reason)) = (res_w > 0, &j.reason) {
                last.text = format!("{}\nreason: {}", last.text, clean(reason, 300));
            }
        }
        if selected {
            buf.set_style(row, th.interact(Interact::Selected));
            for cut in &mut body.cuts[before..] {
                cut.focus = true;
            }
        }
    }

    let used = list
        .len()
        .saturating_sub(first)
        .min(room)
        .max(usize::from(list.is_empty()));
    // Keep the selected job's lines at the bottom of the table.
    for _ in used..room {
        body.next();
    }
    let Some(j) = at.and_then(|at| list.get(at)) else {
        return;
    };
    body.next();
    let since = |t: Option<u64>| {
        t.map_or_else(
            || "-".into(),
            |t| format!("{} ago", ago(now.saturating_sub(t))),
        )
    };
    body.line(
        buf,
        &format!(
            "{} created {}, started {}, finished {}",
            short_id(j.id),
            since(Some(j.created_at_ms)),
            since(j.attempt.started_at_ms),
            since(j.attempt.finished_at_ms)
        ),
        dim,
    );
    let why = j
        .reason
        .as_deref()
        .map_or_else(|| "-".into(), |r| clean(r, 300));
    body.line(buf, &format!("reason: {why}"), fg);
}

/// The I/O side of the screen. Dropping it stops the task; no job is touched.
pub struct Link {
    pub updates: mpsc::Receiver<Update>,
    client: Arc<dyn DevqClient>,
    registrations: mpsc::Sender<Update>,
    requests: mpsc::UnboundedSender<Effect>,
    open: watch::Sender<bool>,
}

impl Link {
    /// Tells the task whether the screen is on: it only asks the pool while it is.
    pub fn set_open(&self, open: bool) {
        self.open
            .send_if_modified(|v| std::mem::replace(v, open) != open);
    }

    pub fn register(&self, entry: Entry) {
        let job = entry.job;
        let _ = self.registrations.try_send(Update::Registered(entry));
        devq_jobs::follow(self.client.clone(), job, self.registrations.clone());
    }

    /// Never waits and never drops: what is sent is what a person's keys asked for.
    pub fn send(&self, effect: Effect) {
        let _ = self.requests.send(effect);
    }
}

/// One look at the pool.
pub async fn fetch(client: &dyn DevqClient) -> Result<Pool, DevqError> {
    let query = ListQuery {
        limit: Some(MAX_LIST_LIMIT),
        ..ListQuery::default()
    };
    let page = client.list(&query).await?;
    let workers = client.workers().await?;
    Ok(Pool {
        jobs: page.jobs,
        more: page.next_cursor.is_some(),
        workers,
        observed_at_ms: page.observed_at_ms,
    })
}

/// Where the watched job's output has been read to.
struct Watched {
    job: JobId,
    generation: u32,
    attempt: Option<AttemptId>,
    cursor: u64,
}

/// One look at the watched job: its status, what its output added, its artifacts. The place in
/// the output only moves when the look is handed back, so a failed call loses nothing.
async fn look(client: &dyn DevqClient, w: &mut Watched) -> Result<JobView, DevqError> {
    /// Pages read in one look; a faster job is caught up on over the next ones.
    const PAGES: usize = 16;
    let status = client.status(w.job).await?;
    let restarted = w.attempt.is_some_and(|a| a != status.attempt.id);
    let mut cursor = if restarted { 0 } else { w.cursor };
    let (mut chunks, mut truncated, mut eof) = (Vec::new(), false, false);
    for _ in 0..PAGES {
        let page = match client.logs(w.job, cursor, 64 * 1024).await {
            Ok(page) => page,
            Err(e) if chunks.is_empty() => return Err(e),
            Err(_) => break,
        };
        truncated |= page.truncated;
        eof = page.eof;
        cursor = page.next_cursor;
        let nothing = page.chunks.is_empty();
        chunks.extend(page.chunks);
        if eof || nothing {
            break;
        }
    }
    let artifacts = client.artifacts(w.job).await.ok().map(|a| a.artifacts);
    w.attempt = Some(status.attempt.id);
    w.cursor = cursor;
    Ok(JobView {
        status,
        restarted,
        chunks,
        truncated,
        eof,
        artifacts,
    })
}

/// Does what a key asked; a cancel or a retry answers with what came of it.
async fn act(
    client: &dyn DevqClient,
    effect: Effect,
    watched: &mut Option<Watched>,
) -> Option<Update> {
    match effect {
        Effect::Close | Effect::Refresh => None,
        Effect::Watch(job) => {
            *watched = job.map(|(job, generation)| Watched {
                job,
                generation,
                attempt: None,
                cursor: 0,
            });
            None
        }
        Effect::Cancel(job) => {
            let said = client.cancel(job).await;
            let said = said.map(|r| format!("cancel asked, the job is {}", r.state.as_str()));
            Some(Update::Acted(job, said))
        }
        Effect::Retry(job, acknowledge) => {
            let said = client.retry(job, acknowledge).await;
            let said = said.map(|r| format!("retry accepted: attempt {}", r.attempt_number));
            Some(Update::Acted(job, said))
        }
    }
}

/// Starts the I/O task, closed. Call it inside a tokio runtime.
pub fn spawn(client: Arc<dyn DevqClient>, every: Duration) -> Link {
    let (updates_tx, updates) = mpsc::channel(64);
    let registrations = updates_tx.clone();
    let followed = client.clone();
    let (requests, mut requests_rx) = mpsc::unbounded_channel();
    let (open, mut open_rx) = watch::channel(false);
    tokio::spawn(async move {
        let mut watched = None;
        loop {
            // What was asked for happens even if the screen closed right after.
            let mut said = Vec::new();
            while let Ok(effect) = requests_rx.try_recv() {
                said.extend(act(&*client, effect, &mut watched).await);
            }
            let is_open = *open_rx.borrow_and_update();
            if is_open {
                said.push(Update::Pool(fetch(&*client).await));
                if let Some(w) = &mut watched {
                    let result = look(&*client, w).await.map(Box::new);
                    said.push(Update::Job {
                        job: w.job,
                        generation: w.generation,
                        result,
                    });
                }
            }
            for update in said {
                if updates_tx.send(update).await.is_err() {
                    return;
                }
            }
            let next = tokio::select! {
                () = tokio::time::sleep(every), if is_open => None,
                r = requests_rx.recv() => match r {
                    Some(effect) => Some(effect),
                    None => return,
                },
                r = open_rx.changed() => match r {
                    Ok(()) => None,
                    Err(_) => return,
                },
            };
            if let Some(effect) = next {
                if let Some(update) = act(&*client, effect, &mut watched).await {
                    if updates_tx.send(update).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    Link {
        updates,
        client: followed,
        registrations,
        requests,
        open,
    }
}
