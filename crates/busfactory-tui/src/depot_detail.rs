//! One passenger on the depot screen (#422): what it is, how it ended, its output as it comes, the files it
//! saved, and cancel and retry behind a question. The output is the passenger's own data: it is cleaned
//! of anything a terminal would obey when drawn, and only the newest [`MAX_LINES`] are kept.

use std::collections::VecDeque;

use busfactory_core::text::strip_ansi;
use busfactory_core::{KeyCode, KeyEvent};
use busfactory_depot_core::api::ParcelInfo;
use busfactory_depot_core::report::{LogChunk, LogStream};
use busfactory_depot_core::resources::{format_bytes, format_cpu, format_memory};
use busfactory_depot_core::{DepotError, PassengerState, PassengerStatus, TicketId, TripId};
use busfactory_trace::view::clean;
use ratatui::buffer::Buffer;
use ratatui::style::{Modifier, Style};

use crate::depot::{ago, short_id, state_colour, Effect, Lines};
use crate::theme::Theme;

/// Output lines kept for one passenger.
pub const MAX_LINES: usize = 5000;
/// Characters kept of one line.
pub const MAX_LINE_CHARS: usize = 4096;

/// What one look at a watched passenger brought.
#[derive(Debug)]
pub struct PassengerView {
    pub status: PassengerStatus,
    /// The output starts over: this is another trip than the last look's.
    pub restarted: bool,
    pub chunks: Vec<LogChunk>,
    /// The fleet dropped output to stay inside its limit.
    pub truncated: bool,
    /// Nothing follows these chunks.
    pub eof: bool,
    /// `None` when the list could not be read this time.
    pub parcels: Option<Vec<ParcelInfo>>,
}

#[derive(Debug)]
struct Line {
    stream: LogStream,
    /// As the passenger wrote it; cleaned when drawn, so an escape split over two chunks is whole.
    raw: String,
    /// No newline yet.
    open: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Output,
    Parcels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Cancel,
    Retry,
}

/// A question on screen. It names the trip it is about, so an answer cannot land on another.
#[derive(Clone, Copy, Debug)]
struct Confirm {
    action: Action,
    trip: TripId,
    /// The previous outcome is unknown: only the acknowledging key says yes.
    unknown: bool,
}

#[derive(Debug)]
pub struct Detail {
    pub passenger: TicketId,
    /// Which watch of the passenger this is: answers to an earlier one are ignored.
    pub generation: u32,
    status: Option<PassengerStatus>,
    error: Option<DepotError>,
    lines: VecDeque<Line>,
    /// Lines that left the front of the buffer.
    dropped: usize,
    truncated: bool,
    eof: bool,
    parcels: Vec<ParcelInfo>,
    tab: Tab,
    follow: bool,
    /// While paused, the line the window ends before, counted from the first ever received.
    bottom: usize,
    confirm: Option<Confirm>,
    /// What the last action said, and whether it is bad news.
    message: Option<(String, bool)>,
}

/// What a key did to the detail view.
pub(crate) enum Pressed {
    Stay(Option<Effect>),
    Back,
}

fn can(action: Action, state: PassengerState) -> bool {
    match action {
        Action::Cancel => state.can_become(PassengerState::CancelRequested),
        Action::Retry => state.is_settled(),
    }
}

impl Detail {
    pub(crate) fn new(passenger: PassengerStatus, generation: u32) -> Self {
        Self {
            passenger: passenger.id,
            generation,
            status: Some(passenger),
            error: None,
            lines: VecDeque::new(),
            dropped: 0,
            truncated: false,
            eof: false,
            parcels: Vec::new(),
            tab: Tab::Output,
            follow: true,
            bottom: 0,
            confirm: None,
            message: None,
        }
    }

    pub fn status(&self) -> Option<&PassengerStatus> {
        self.status.as_ref()
    }

    pub fn error(&self) -> Option<&DepotError> {
        self.error.as_ref()
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    /// Lines held now.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub(crate) fn apply(&mut self, result: Result<PassengerView, DepotError>) {
        let view = match result {
            // What is on screen stays; the watcher goes on from the same place.
            Err(e) => return self.error = Some(e),
            Ok(view) => view,
        };
        self.error = None;
        if view.restarted {
            self.lines.clear();
            self.dropped = 0;
            self.bottom = 0;
            self.follow = true;
        }
        for chunk in &view.chunks {
            self.push(chunk);
        }
        self.truncated = view.truncated;
        self.eof = view.eof;
        if let Some(a) = view.parcels {
            self.parcels = a;
        }
        self.status = Some(view.status);
    }

    pub(crate) fn acted(&mut self, result: Result<String, DepotError>) {
        self.message = Some(match result {
            Ok(said) => (said, false),
            Err(e) => (format!("refused: {}", clean(&e.message, 300)), true),
        });
    }

    fn push(&mut self, chunk: &LogChunk) {
        let mut rest = chunk.data.as_str();
        while !rest.is_empty() {
            let (part, ended, after) = match rest.split_once('\n') {
                Some((part, after)) => (part, true, after),
                None => (rest, false, ""),
            };
            rest = after;
            match self.lines.back_mut() {
                Some(l) if l.open && l.stream == chunk.stream => {
                    let room = MAX_LINE_CHARS.saturating_sub(l.raw.chars().count());
                    l.raw.extend(part.chars().take(room));
                    l.open = !ended;
                }
                _ => self.lines.push_back(Line {
                    stream: chunk.stream,
                    raw: part.chars().take(MAX_LINE_CHARS).collect(),
                    open: !ended,
                }),
            }
            while self.lines.len() > MAX_LINES {
                self.lines.pop_front();
                self.dropped += 1;
            }
        }
    }

    /// Moves the paused window; moving at all pauses.
    fn scroll(&mut self, by: isize) {
        let end = self.dropped + self.lines.len();
        if self.follow {
            self.follow = false;
            self.bottom = end;
        }
        self.bottom = self
            .bottom
            .saturating_add_signed(by)
            .clamp(self.dropped, end);
    }

    fn ask(&mut self, action: Action) {
        let Some(s) = &self.status else { return };
        if !can(action, s.state) {
            let why = match action {
                Action::Cancel => {
                    format!("nothing to cancel: the passenger is {}", s.state.as_str())
                }
                Action::Retry => format!(
                    "no retry yet: the passenger is {}; cancel it or wait",
                    s.state.as_str()
                ),
            };
            self.message = Some((why, true));
            return;
        }
        self.message = None;
        self.confirm = Some(Confirm {
            action,
            trip: s.trip.id,
            unknown: action == Action::Retry && s.state == PassengerState::OutcomeUnknown,
        });
    }

    fn answer(&mut self, c: Confirm, code: KeyCode) -> Option<Effect> {
        let yes = if c.unknown {
            KeyCode::Char('a')
        } else {
            KeyCode::Char('y')
        };
        if matches!(code, KeyCode::Esc | KeyCode::Char('n')) {
            self.confirm = None;
            self.message = Some(("nothing was done".into(), false));
            return None;
        }
        // Any other key leaves the question standing.
        if code != yes {
            return None;
        }
        self.confirm = None;
        let still = self
            .status
            .as_ref()
            .is_some_and(|s| s.trip.id == c.trip && can(c.action, s.state));
        if !still {
            self.message = Some((
                "the passenger changed while you were asked; nothing was done".into(),
                true,
            ));
            return None;
        }
        self.message = Some(("asking the fleet...".into(), false));
        Some(match c.action {
            Action::Cancel => Effect::Cancel(self.passenger),
            Action::Retry => Effect::Retry(self.passenger, c.unknown),
        })
    }

    pub(crate) fn key(&mut self, ev: KeyEvent) -> Pressed {
        const PAGE: isize = 10;
        if let Some(c) = self.confirm {
            return Pressed::Stay(self.answer(c, ev.code));
        }
        match ev.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => return Pressed::Back,
            KeyCode::Up | KeyCode::Char('k') => self.scroll(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll(1),
            KeyCode::PageUp => self.scroll(-PAGE),
            KeyCode::PageDown => self.scroll(PAGE),
            KeyCode::Char('g') => self.scroll(isize::MIN + 1),
            KeyCode::Char('G') => self.follow = true,
            KeyCode::Char(' ') if self.follow => self.scroll(0),
            KeyCode::Char(' ') => self.follow = true,
            KeyCode::Char('o') => self.tab = Tab::Output,
            KeyCode::Char('a') => self.tab = Tab::Parcels,
            KeyCode::Char('c') => self.ask(Action::Cancel),
            KeyCode::Char('R') => self.ask(Action::Retry),
            KeyCode::Char('r') => return Pressed::Stay(Some(Effect::Refresh)),
            _ => {}
        }
        Pressed::Stay(None)
    }
}

/// A line of output made safe to draw: no escape sequence or control character survives, and
/// invisible ones are spelled out. A `\r` shows what a terminal would be left with.
fn shown(raw: &str, width: usize) -> String {
    let last = raw.trim_end_matches('\r').rsplit('\r').next().unwrap_or("");
    clean(&strip_ansi(last).replace('\t', "    "), width)
}

pub(crate) const HELP: [&str; 9] = [
    "Up/Down, j/k      scroll the output, which pauses it",
    "PgUp/PgDn, g      a page, the first line kept",
    "space             pause and resume following",
    "G                 follow the newest output again",
    "o, a              output, parcels",
    "c                 cancel the passenger (asks first)",
    "R                 a new trip of a finished passenger (asks first)",
    "r                 ask the fleet again now",
    "Esc or q          back to the list; the passenger goes on",
];

/// What is known of the passenger, above its output.
pub fn estimate_lines(passenger: &PassengerStatus) -> Vec<String> {
    passenger
        .estimate
        .iter()
        .map(|estimate| format!("estimate: {}", estimate.line()))
        .collect()
}

fn facts(buf: &mut Buffer, body: &mut Lines, s: &PassengerStatus, bus: &str, now: u64, th: &Theme) {
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let head = format!("{}  trip {}  bus {bus}", s.state.as_str(), s.trip.number);
    body.line(
        buf,
        &head,
        Style::new()
            .fg(state_colour(s.state, th))
            .add_modifier(Modifier::BOLD),
    );
    body.line(
        buf,
        &format!("command: {}", clean(&s.request.argv.join(" "), 300)),
        fg,
    );
    let r = &s.request;
    body.line(
        buf,
        &format!(
            "{} cpu {}  image {}  project {}",
            format_cpu(r.resources.nano_cpus),
            format_memory(r.resources.memory_bytes),
            clean(&r.image, 40),
            clean(r.project.as_deref().unwrap_or("-"), 40),
        ),
        dim,
    );
    let since = |t: Option<u64>| {
        t.map_or_else(
            || "-".into(),
            |t| format!("{} ago", ago(now.saturating_sub(t))),
        )
    };
    body.line(
        buf,
        &format!(
            "created {}, started {}, finished {}",
            since(Some(s.created_at_ms)),
            since(s.trip.started_at_ms),
            since(s.trip.finished_at_ms)
        ),
        dim,
    );
    if let Some(reason) = &s.reason {
        body.line(buf, &format!("reason: {}", clean(reason, 300)), fg);
    }
    if let Some(o) = &s.trip.outcome {
        let mut line = format!("result: {:?}", o.outcome);
        if let Some(code) = o.command_exit_code {
            line.push_str(&format!(", exit code {code}"));
        }
        if let Some(code) = o.error_code {
            line.push_str(&format!(", {}", code.as_str()));
        }
        if o.oom != Default::default() {
            line.push_str(&format!(", out of memory {:?}", o.oom).to_lowercase());
        }
        if let Some(m) = &o.message {
            line.push_str(&format!(": {}", clean(m, 200)));
        }
        body.line(buf, &line, fg);
    }
    for line in estimate_lines(s) {
        let over = s.estimate.as_ref().is_some_and(|e| e.over_asked);
        let style = if over { Style::new().fg(th.warn) } else { dim };
        body.line(buf, &clean(&line, 400), style);
    }
}

/// Draws the passenger into the screen's body and its two bottom lines.
pub(crate) fn render(
    buf: &mut Buffer,
    body: &mut Lines,
    bottom: &mut Lines,
    d: &Detail,
    bus: &str,
    now: u64,
    th: &Theme,
) {
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let bad = Style::new().fg(th.error).add_modifier(Modifier::BOLD);
    if let Some(s) = &d.status {
        facts(buf, body, s, bus, now, th);
    }
    let width = usize::from(body.left.width);
    let tab = match d.tab {
        Tab::Output => {
            let mut t = format!("[output] parcels({})", d.parcels.len());
            t.push_str(if d.follow {
                "  following"
            } else {
                "  PAUSED, space resumes"
            });
            if d.truncated {
                t.push_str("  (fleet dropped output)");
            }
            if d.dropped > 0 {
                t.push_str(&format!("  ({} older lines not kept)", d.dropped));
            }
            if d.eof {
                t.push_str("  end of output");
            }
            t
        }
        Tab::Parcels => format!("output [parcels({})]", d.parcels.len()),
    };
    body.line(
        buf,
        &tab,
        Style::new().fg(th.fg).add_modifier(Modifier::BOLD),
    );

    // The question or the last answer takes the line under the output.
    let room = usize::from(body.left.height.saturating_sub(1));
    match d.tab {
        Tab::Output => {
            let end = d.lines.len();
            // Scrolled to the very top, the window is still full.
            let last = if d.follow {
                end
            } else {
                d.bottom.saturating_sub(d.dropped).clamp(end.min(room), end)
            };
            let first = last.saturating_sub(room);
            if end == 0 {
                body.line(buf, "  no output yet", dim);
            }
            for l in d.lines.iter().skip(first).take(last - first) {
                let (mark, style) = match l.stream {
                    LogStream::Stdout => ("  ", fg),
                    LogStream::Stderr => ("! ", Style::new().fg(th.warn)),
                };
                body.line(buf, &format!("{mark}{}", shown(&l.raw, width)), style);
            }
            for _ in (last - first).max(1)..room {
                body.next();
            }
        }
        Tab::Parcels => {
            if d.parcels.is_empty() {
                body.line(buf, "  no parcels", dim);
            }
            for a in d.parcels.iter().take(room) {
                let digest: String = a.sha256.chars().take(12).collect();
                body.line(
                    buf,
                    &format!(
                        "  {}  {}  sha256 {}",
                        clean(&a.name, 120),
                        format_bytes(a.size),
                        clean(&digest, 12)
                    ),
                    fg,
                );
            }
            for _ in d.parcels.len().max(1)..room {
                body.next();
            }
        }
    }

    match (&d.confirm, &d.message) {
        (Some(c), _) => {
            let id = short_id(d.passenger);
            let ask = match (c.action, c.unknown) {
                (Action::Cancel, _) => format!("cancel passenger {id}?  y yes, n no"),
                (Action::Retry, false) => format!("run passenger {id} again?  y yes, n no"),
                (Action::Retry, true) => {
                    format!("{id}: outcome unknown, it may have run. a accept and retry, n no")
                }
            };
            body.line(
                buf,
                &ask,
                Style::new().fg(th.warn).add_modifier(Modifier::BOLD),
            );
        }
        (None, Some((said, is_bad))) => body.line(buf, said, if *is_bad { bad } else { fg }),
        (None, None) => {}
    }

    let keys = if usize::from(bottom.left.width) >= 76 {
        "space pause  o output  a parcels  c cancel  R retry  ? keys  Esc back"
    } else {
        "space o a c R  ? keys  Esc back"
    };
    bottom.line(buf, "leaving never cancels a passenger", dim);
    bottom.line(buf, keys, dim);
}
