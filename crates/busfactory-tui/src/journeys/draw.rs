use busfactory_core::live::{
    needs_person, telemetry, CliEnd, CliState, CliTelemetry, Journey, Usage, Wait,
};
use busfactory_core::route::sched::{JourneyState, Status};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use uuid::Uuid;

use super::tabs::{Ends, Selected, Tabs};
use crate::theme::Theme;

const STOP_MIN: usize = 10;
const STOP_MAX: usize = 24;
const STATE_WIDTH: usize = 26;

fn clean(text: &str) -> String {
    text.replace('\u{2800}', " ")
        .chars()
        .filter(|c| !busfactory_core::shown::is_hidden(*c))
        .collect()
}

fn fit(text: &str, width: usize) -> String {
    let text = clean(text);
    if text.chars().count() <= width {
        return text;
    }
    match width {
        0 => String::new(),
        _ => text.chars().take(width - 1).chain(['…']).collect(),
    }
}

fn pad(text: &str, width: usize) -> String {
    format!("{:<width$}", fit(text, width))
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

fn count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1000.0),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

fn journey_word(state: JourneyState) -> &'static str {
    match state {
        JourneyState::Queued => "queued",
        JourneyState::Running => "running",
        JourneyState::WaitingApproval => "waiting for approval",
        JourneyState::Completed => "completed",
        JourneyState::Failed => "failed",
        JourneyState::Cancelled => "cancelled",
        JourneyState::Interrupted => "interrupted",
        JourneyState::RequiresReconciliation => "needs reconciliation",
    }
}

fn status_word(status: &Status) -> &'static str {
    match status {
        Status::Pending => "pending",
        Status::Ready => "ready",
        Status::WaitingApproval => "held",
        Status::Running => "running",
        Status::Completed => "done",
        Status::Failed { .. } => "failed",
        Status::Skipped => "skipped",
        Status::Cancelled => "cancelled",
        Status::Interrupted => "interrupted",
        Status::Escalated => "escalated",
        Status::RequiresReconciliation => "needs reconciliation",
    }
}

fn state_text(row: &CliTelemetry) -> String {
    let base = match &row.state {
        CliState::Starting => "starting".to_owned(),
        CliState::Idle => "idle".to_owned(),
        CliState::Working => "working".to_owned(),
        CliState::Waiting {
            wait: Wait::Startup,
        } => "waiting: startup".to_owned(),
        CliState::Waiting {
            wait: Wait::Question,
        } => "waiting: question".to_owned(),
        CliState::Waiting {
            wait: Wait::Permission { tool, .. },
        } => match tool {
            Some(tool) => format!("waiting: permission ({})", clean(tool)),
            None => "waiting: permission".to_owned(),
        },
        CliState::Ended { end } => match end {
            CliEnd::Exited { code } => format!("ended: exited {code}"),
            CliEnd::Signalled { signal } => format!("ended: signalled {signal}"),
            CliEnd::Stopped => "ended: stopped".to_owned(),
            CliEnd::Lost => "ended: lost".to_owned(),
        },
    };
    if row.stalled {
        format!("{base}, stalled")
    } else {
        base
    }
}

fn known(usage: &Option<Usage>) -> Option<&Usage> {
    usage.as_ref().filter(|u| {
        u.input_tokens + u.output_tokens + u.cache_read_tokens + u.cache_write_tokens > 0
    })
}

fn tokens(usage: &Option<Usage>) -> String {
    known(usage).map_or("?".to_owned(), |u| count(u.input_tokens + u.output_tokens))
}

fn split(usage: &Option<Usage>) -> String {
    known(usage).map_or("?".to_owned(), |u| {
        format!(
            "in {} out {} cache {}",
            count(u.input_tokens),
            count(u.output_tokens),
            count(u.cache_read_tokens + u.cache_write_tokens)
        )
    })
}

fn cost(usage: &Option<Usage>) -> String {
    usage
        .as_ref()
        .and_then(|u| u.estimated_cost_usd)
        .map_or("?".to_owned(), |c| format!("~${c:.2}"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Stop,
    Attempt,
    Account,
    State,
    InState,
    Time,
    Tokens,
    Split,
    Cost,
    Failure,
}

impl Field {
    fn width(self) -> usize {
        match self {
            Field::Stop => STOP_MIN,
            Field::Attempt => 3,
            Field::Account => 10,
            Field::State => STATE_WIDTH,
            Field::InState => 8,
            Field::Time => 7,
            Field::Tokens => 7,
            Field::Split => 30,
            Field::Cost => 10,
            Field::Failure => 16,
        }
    }

    fn head(self, wide: bool) -> &'static str {
        match (self, wide) {
            (Field::Stop, _) => "stop",
            (Field::Attempt, _) => "try",
            (Field::Account, _) => "account",
            (Field::State, _) => "state",
            (Field::InState, _) => "in state",
            (Field::Time, _) => "time",
            (Field::Tokens, _) => "tokens",
            (Field::Split, _) => "tokens (in, out, cache)",
            (Field::Cost, false) => "cost~",
            (Field::Cost, true) => "cost (est)",
            (Field::Failure, _) => "last failure",
        }
    }

    fn text(self, row: &CliTelemetry) -> String {
        let ended = row.ended_ms.is_some();
        match self {
            Field::Stop => row.stop.clone(),
            Field::Attempt => format!("#{}", row.attempt),
            Field::Account => row.account.clone(),
            Field::State => state_text(row),
            Field::InState if ended => "-".to_owned(),
            Field::InState => duration(row.in_state_ms),
            Field::Time => duration(row.stop_ms),
            Field::Tokens => tokens(&row.usage),
            Field::Split => split(&row.usage),
            Field::Cost => cost(&row.usage),
            Field::Failure => row.failure.clone().unwrap_or_else(|| "-".to_owned()),
        }
    }
}

fn columns(width: usize) -> Vec<Field> {
    let order = [
        Field::Stop,
        Field::Attempt,
        Field::Account,
        Field::State,
        Field::InState,
        Field::Time,
        Field::Tokens,
        Field::Split,
        Field::Cost,
        Field::Failure,
    ];
    let used = |fields: &[Field]| {
        2 + fields.iter().map(|f| f.width()).sum::<usize>() + fields.len().saturating_sub(1)
    };
    let mut extras = Vec::new();
    for extra in [Field::Attempt, Field::Account, Field::Split, Field::Failure] {
        let trial: Vec<Field> = order
            .iter()
            .copied()
            .filter(|f| {
                !matches!(
                    f,
                    Field::Attempt | Field::Account | Field::Split | Field::Failure
                ) || extras.contains(f)
                    || *f == extra
            })
            .collect();
        if used(&trial) <= width {
            extras.push(extra);
        }
    }
    order
        .iter()
        .copied()
        .filter(|f| {
            !matches!(
                f,
                Field::Attempt | Field::Account | Field::Split | Field::Failure
            ) || extras.contains(f)
        })
        .collect()
}

struct Canvas<'a> {
    buf: &'a mut Buffer,
    area: Rect,
}

impl Canvas<'_> {
    fn put(&mut self, y: u16, x: u16, text: &str, style: Style) -> u16 {
        if y >= self.area.height || x >= self.area.width {
            return x;
        }
        let room = usize::from(self.area.width - x);
        let shown: String = clean(text).chars().take(room).collect();
        self.buf
            .set_stringn(self.area.x + x, self.area.y + y, &shown, room, style);
        x + u16::try_from(shown.chars().count()).unwrap_or(0)
    }

    fn fill(&mut self, y: u16, style: Style) {
        if y < self.area.height {
            let row = Rect::new(self.area.x, self.area.y + y, self.area.width, 1);
            self.buf.set_style(row, style);
        }
    }
}

struct Look {
    plain: Style,
    dim: Style,
    warn: Style,
    chosen: Style,
    raised: Style,
}

fn style(fg: Color, bg: Color) -> Style {
    Style::new().fg(fg).bg(bg)
}

fn look(theme: &Theme) -> Look {
    let emphasis = if theme.mono {
        Modifier::BOLD | Modifier::REVERSED
    } else {
        Modifier::BOLD
    };
    Look {
        plain: style(theme.fg, theme.panel),
        dim: style(theme.dim_text, theme.panel),
        warn: style(theme.warn, theme.panel).add_modifier(Modifier::BOLD),
        chosen: style(theme.fg, theme.selected).add_modifier(emphasis),
        raised: style(theme.fg, theme.highlight).add_modifier(Modifier::BOLD),
    }
}

fn tab_bar(tabs: &Tabs, canvas: &mut Canvas, look: &Look, theme: &Theme) {
    canvas.fill(0, look.plain);
    let width = usize::from(canvas.area.width);
    let titles = tabs.titles();
    let at = tabs.position();
    let labels: Vec<(String, bool)> = titles
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let open = if i == at { '[' } else { ' ' };
            match title.strip_suffix(" !") {
                Some(name) => (format!("{open}{} {}", i + 1, clean(name)), true),
                None => (format!("{open}{} {}", i + 1, clean(title)), false),
            }
        })
        .collect();
    let size = |label: &(String, bool)| label.0.chars().count() + if label.1 { 2 } else { 0 } + 1;
    let mut first = 0;
    while first < at && labels[first..=at].iter().map(size).sum::<usize>() > width {
        first += 1;
    }
    let selected = style(theme.fg, theme.selected).add_modifier(if theme.mono {
        Modifier::BOLD | Modifier::REVERSED
    } else {
        Modifier::BOLD | Modifier::UNDERLINED
    });
    let mut x = 0u16;
    for (i, label) in labels.iter().enumerate().skip(first) {
        if usize::from(x) + size(label) > width {
            canvas.put(0, x, "…", look.dim);
            break;
        }
        let (text_style, mark_style) = if i == at {
            (
                selected,
                style(theme.warn, theme.selected).add_modifier(Modifier::BOLD),
            )
        } else {
            (look.dim, look.warn)
        };
        x = canvas.put(0, x, &label.0, text_style);
        if label.1 {
            x = canvas.put(0, x, " !", mark_style);
        }
        x = canvas.put(0, x, if i == at { "]" } else { " " }, text_style);
    }
}

fn reasons(journey: &Journey, rows: &[CliTelemetry]) -> Vec<String> {
    let mut why = Vec::new();
    match journey.state {
        JourneyState::Interrupted => why.push("interrupted, one yes carries on".to_owned()),
        JourneyState::WaitingApproval => why.push("waiting for approval".to_owned()),
        JourneyState::RequiresReconciliation => why.push("needs reconciliation".to_owned()),
        _ => {}
    }
    for (stop, status) in &journey.stops {
        if matches!(status, Status::WaitingApproval | Status::Escalated) {
            why.push(format!("{stop} is {}", status_word(status)));
        }
    }
    for row in rows.iter().filter(|r| r.needs_person) {
        why.push(match &row.state {
            CliState::Waiting {
                wait: Wait::Startup,
            } => format!("{} is stuck at startup", row.stop),
            CliState::Waiting {
                wait: Wait::Question,
            } => format!("{} asks a question", row.stop),
            CliState::Waiting { .. } => format!("{} waits at a permission prompt", row.stop),
            _ => format!("{} asks you something", row.stop),
        });
    }
    why
}

fn waits(tabs: &Tabs, id: Uuid) -> impl Iterator<Item = String> + '_ {
    tabs.waiting
        .iter()
        .filter(move |(journey, _, _)| *journey == id)
        .map(|(_, stop, why)| format!("{stop} waits: {why}"))
}

fn overview(tabs: &Tabs, canvas: &mut Canvas, look: &Look, theme: &Theme, now_ms: u64) {
    let height = canvas.area.height;
    let bottom = if height >= 3 { height - 1 } else { height };
    let journeys = tabs.journeys();
    let rows: Vec<(Uuid, Uuid)> = journeys
        .iter()
        .flat_map(|(id, _)| tabs.clis_of(*id).into_iter().map(|cli| (*id, cli)))
        .collect();
    let chosen = rows.get(tabs.overview_row(&rows)).map(|(_, cli)| *cli);
    let mut y = 1;
    for (id, journey) in journeys {
        if y >= bottom {
            break;
        }
        canvas.fill(y, look.plain);
        let mark = if needs_person(journey) { "! " } else { "" };
        let head = format!("{mark}{}", journey.route);
        let style = if mark.is_empty() {
            look.plain.add_modifier(Modifier::BOLD)
        } else {
            look.warn
        };
        let x = canvas.put(y, 0, &head, style);
        canvas.put(y, x + 2, journey_word(journey.state), look.plain);
        y += 1;
        y = table(
            canvas,
            y,
            bottom,
            &telemetry(id, journey, now_ms),
            chosen,
            theme,
            look,
        );
        let asks = journey.clis.values().filter_map(|row| {
            let question = row.asks.as_ref()?;
            Some((format!("{} asks: {question}", row.stop), look.warn))
        });
        for (line, style) in asks.chain(waits(tabs, id).map(|why| (why, look.dim))) {
            if y < bottom {
                canvas.put(y, 2, &line, style);
                y += 1;
            }
        }
    }
    if height >= 3 {
        let hint = "Ctrl+Left/Right tabs  Up/Down CLI  Enter opens it  Esc main";
        canvas.put(height - 1, 0, hint, look.dim);
    }
}

fn table(
    canvas: &mut Canvas,
    mut y: u16,
    bottom: u16,
    rows: &[CliTelemetry],
    chosen: Option<Uuid>,
    theme: &Theme,
    look: &Look,
) -> u16 {
    let width = usize::from(canvas.area.width);
    let fields = columns(width);
    let flex = (width - fields.iter().map(|f| f.width()).sum::<usize>().min(width))
        .saturating_sub(2 + fields.len() - 1);
    let stop_width = (STOP_MIN + flex).min(STOP_MAX);
    let cells = |texts: Vec<String>| -> Vec<(usize, String)> {
        fields
            .iter()
            .zip(texts)
            .map(|(f, text)| {
                (
                    if *f == Field::Stop {
                        stop_width
                    } else {
                        f.width()
                    },
                    text,
                )
            })
            .collect()
    };
    let wide = width >= 100;
    let head: Vec<String> = fields.iter().map(|f| f.head(wide).to_owned()).collect();
    let line = |cells: Vec<(usize, String)>| {
        let texts: Vec<String> = cells.iter().map(|(w, t)| pad(t, *w)).collect();
        format!("  {}", texts.join(" "))
    };
    if y < bottom {
        canvas.put(y, 0, &line(cells(head)), look.dim);
        y += 1;
    }
    for row in rows {
        if y >= bottom {
            break;
        }
        let is_chosen = Some(row.cli) == chosen;
        let base = if is_chosen { look.chosen } else { look.plain };
        canvas.fill(y, base);
        let texts: Vec<String> = fields.iter().map(|f| f.text(row)).collect();
        let text = line(cells(texts));
        canvas.put(y, 0, &text, base);
        canvas.put(y, 0, if is_chosen { "> " } else { "  " }, base);
        let at = 2 + fields
            .iter()
            .take_while(|f| **f != Field::State)
            .map(|f| if *f == Field::Stop { stop_width } else { f.width() } + 1)
            .sum::<usize>();
        let bg = if is_chosen {
            theme.selected
        } else {
            theme.panel
        };
        let state_style = if row.needs_person {
            style(theme.warn, bg).add_modifier(Modifier::BOLD)
        } else if matches!(
            &row.state,
            CliState::Ended {
                end: CliEnd::Signalled { .. } | CliEnd::Lost
            }
        ) || matches!(&row.state, CliState::Ended { end: CliEnd::Exited { code } } if *code != 0)
        {
            style(theme.error, bg)
        } else if matches!(
            row.state,
            CliState::Ended {
                end: CliEnd::Exited { code: 0 }
            }
        ) {
            style(theme.ok, bg)
        } else {
            base
        };
        canvas.put(
            y,
            u16::try_from(at).unwrap_or(0),
            &pad(&state_text(row), STATE_WIDTH),
            state_style,
        );
        y += 1;
    }
    y
}

fn going(journey: &Journey) -> usize {
    journey
        .clis
        .values()
        .filter(|c| !matches!(c.state, CliState::Ended { .. }))
        .count()
}

fn buttons(keep: &str, end: &str, kept: bool) -> String {
    if kept {
        format!("[ {keep} ]    {end}")
    } else {
        format!("  {keep}    [ {end} ]")
    }
}

fn end_question(tabs: &Tabs, ends: Ends, keep: bool) -> Option<[String; 4]> {
    let route = |id: Uuid| Some(clean(&tabs.journey(id)?.0.route));
    let stop = |cli: Uuid| {
        let mut all = tabs.registry.journeys().values();
        all.find_map(|journey| Some(clean(&journey.clis.get(&cli)?.stop)))
    };
    let (asks, about, end) = match ends {
        Ends::Tab(id) if tabs.registry.may_close(id).is_err() => (
            format!("Stop \"{}\" and close its tab?", route(id)?),
            format!(
                "{} CLIs are still going. Stopping ends all of them.",
                going(tabs.journey(id)?.0)
            ),
            "Stop and close",
        ),
        Ends::Tab(id) => (
            format!("Close the tab of \"{}\"?", route(id)?),
            "Nothing is stopped by it.".to_owned(),
            "Close",
        ),
        Ends::Try(cli) => (
            format!("Fail stop \"{}\"?", stop(cli)?),
            "Its CLI ends, and the route may try it again.".to_owned(),
            "Fail it",
        ),
        Ends::Stop(cli) => (
            format!("Stop \"{}\" for good?", stop(cli)?),
            "Its CLI ends, and it is not tried again.".to_owned(),
            "Stop it",
        ),
        Ends::Journey(id) => (
            format!("Discard \"{}\" for good?", route(id)?),
            "Nobody can go on with it after that.".to_owned(),
            "Discard",
        ),
    };
    Some([
        asks,
        about,
        buttons("Keep", end, keep),
        "Left/Right choose, Enter confirms, Esc keeps".to_owned(),
    ])
}

fn wrapped(text: &str, width: u16) -> Vec<String> {
    let width = usize::from(width).max(1);
    let mut rows: Vec<String> = Vec::new();
    for word in text.split_whitespace().map(clean) {
        let long: Vec<char> = word.chars().collect();
        match rows.last_mut() {
            Some(row) if row.chars().count() + 1 + long.len() <= width => {
                row.push(' ');
                row.push_str(&word);
            }
            _ => rows.extend(
                long.chunks(width)
                    .map(|part| part.iter().collect::<String>()),
            ),
        }
    }
    rows
}

fn quit_question(tabs: &Tabs, stay: bool) -> [String; 4] {
    let clis: usize = tabs.registry.journeys().values().map(going).sum();
    [
        "Quit busfactory?".to_owned(),
        format!("{clis} CLIs work. Quitting stops them; go on with them later."),
        buttons("Stay", "Stop and quit", stay),
        "Left/Right choose, Enter confirms, Esc stays, Ctrl+C quits".to_owned(),
    ]
}

fn dialog(lines: &[String; 4], canvas: &mut Canvas, look: &Look, theme: &Theme) {
    let (width, height) = (canvas.area.width, canvas.area.height);
    if height < 9 || width < 30 {
        let one = format!("{} {}", lines[0], lines[2]);
        canvas.fill(height - 1, look.raised);
        canvas.put(height - 1, 0, &one, look.raised);
        return;
    }
    let (box_w, box_h) = (width.min(64), 6);
    let (left, top) = ((width - box_w) / 2, (height - box_h) / 2);
    let inside = Rect::new(canvas.area.x + left, canvas.area.y + top, box_w, box_h);
    canvas.buf.set_style(inside, look.raised);
    for (i, text) in lines.iter().enumerate() {
        let y = top + 1 + u16::try_from(i).unwrap_or(0);
        let text_style = if i == 2 {
            look.raised.bg(theme.selected)
        } else {
            look.raised
        };
        let line = format!(" {}", fit(text, usize::from(box_w) - 2));
        canvas.put(y, left, &pad(&line, usize::from(box_w)), text_style);
    }
    canvas.put(top, left, &"-".repeat(usize::from(box_w)), look.raised);
    canvas.put(
        top + box_h - 1,
        left,
        &"-".repeat(usize::from(box_w)),
        look.raised,
    );
}

fn body(tabs: &Tabs, id: Uuid, canvas: &mut Canvas, look: &Look, theme: &Theme, now_ms: u64) {
    let Some((journey, owned)) = tabs.journey(id) else {
        return;
    };
    let height = canvas.area.height;
    let bottom = if height >= 3 { height - 1 } else { height };
    canvas.fill(1, look.plain);
    let rows = telemetry(id, journey, now_ms);
    let chosen = tabs.chosen_cli(id);

    let mut x = canvas.put(
        1,
        0,
        &journey.route,
        look.plain.add_modifier(Modifier::BOLD),
    );
    x = canvas.put(1, x + 2, journey_word(journey.state), look.plain);
    x = canvas.put(
        1,
        x + 2,
        &duration(now_ms.saturating_sub(journey.started_ms)),
        look.plain,
    );
    if !owned {
        x = canvas.put(
            1,
            x + 2,
            "read-only",
            look.plain.add_modifier(Modifier::BOLD),
        );
    }
    canvas.put(1, x + 2, &journey.project.to_string_lossy(), look.dim);
    let mut y = 2;

    if needs_person(journey) && y < bottom {
        let why = reasons(journey, &rows).join("; ");
        canvas.put(y, 0, &format!("! needs a person: {why}"), look.warn);
        y += 1;
    }
    if !journey.stops.is_empty() && y < bottom {
        let stops: Vec<String> = journey
            .stops
            .iter()
            .map(|(name, status)| format!("{name} {}", status_word(status)))
            .collect();
        canvas.put(y, 0, &format!("stops: {}", stops.join(", ")), look.dim);
        y += 1;
    }
    y = table(canvas, y, bottom, &rows, chosen, theme, look);
    let failed = rows
        .iter()
        .find(|row| Some(row.cli) == chosen)
        .and_then(|row| Some(format!("{} failed: {}", row.stop, row.failure.as_ref()?)));
    let refused = tabs.refused.get(&id);
    let refused = refused.map(|why| (format!("It did not go on: {why}"), look.warn));
    let notice = tabs.notice.clone().map(|notice| (notice, look.warn));
    let dim = failed.into_iter().chain(waits(tabs, id));
    let said = dim.map(|why| (why, look.dim)).chain(refused).chain(notice);
    for (text, text_style) in said {
        for row in wrapped(&text, canvas.area.width) {
            if y < bottom {
                canvas.put(y, 0, &row, text_style);
                y += 1;
            }
        }
    }

    let asked: Vec<&CliTelemetry> = rows.iter().filter(|r| r.needs_person).collect();
    for row in asked {
        if y >= bottom {
            break;
        }
        let question = journey.clis.get(&row.cli).and_then(|c| c.asks.clone());
        let text = match question {
            Some(q) => format!("? {} asks: {q}", row.stop),
            None => format!(
                "? {} waits for you: choose it, press Enter, answer in its own dialog",
                row.stop
            ),
        };
        canvas.put(y, 0, &text, look.warn);
        y += 1;
    }
    if let Some(note) = chosen
        .and_then(|c| journey.clis.get(&c))
        .and_then(|c| c.note.clone())
    {
        if y < bottom {
            canvas.put(y, 0, &format!("note: {note}"), look.dim);
            y += 1;
        }
    }
    let answering = tabs.answering.as_ref().filter(|_| y < bottom);
    if let Some((cli, text)) = answering {
        let stop = journey.clis.get(cli).map_or("the CLI", |c| c.stop.as_str());
        let line = format!("answer to {stop}: {text}_  Enter sends, Esc keeps it open");
        canvas.fill(y, look.raised);
        canvas.put(y, 0, &line, look.raised);
        y += 1;
    }
    if let Some(cli) = tabs.keyboard() {
        if y < bottom {
            let stop = journey
                .clis
                .get(&cli)
                .map_or("the CLI", |c| c.stop.as_str());
            canvas.fill(y, look.raised);
            canvas.put(
                y,
                0,
                &format!("keyboard: every key goes to {stop}. Ctrl+] takes it back."),
                look.raised,
            );
            y += 1;
        }
    }
    if let Some(cli) = chosen {
        if y < bottom {
            let stop = journey.clis.get(&cli).map_or("", |c| c.stop.as_str());
            canvas.put(y, 0, &format!("screen of {stop}, plain text"), look.dim);
            y += 1;
        }
        let room = usize::from(bottom.saturating_sub(y));
        match tabs.screens.get(&cli) {
            Some(screen) => {
                let mut lines: Vec<&String> = screen.lines.iter().collect();
                while lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.pop();
                }
                let from = lines.len().saturating_sub(room);
                for line in &lines[from..] {
                    canvas.put(y, 0, line, look.plain);
                    y += 1;
                }
            }
            None if room > 0 => {
                canvas.put(y, 0, "nothing drawn yet", look.dim);
            }
            None => {}
        }
    }
    if height >= 3 {
        let hint = match (tabs.keyboard().is_some(), owned) {
            (true, _) => "Ctrl+] gives the keyboard back",
            (false, _) if journey.state == JourneyState::Interrupted => {
                "y goes on with all of it  d discards it  Ctrl+Left/Right tabs  w close  Esc main"
            }
            (false, true) if canvas.area.width < 96 => {
                "Up/Down CLI  Enter keyboard  a answer  f fail  x stop  w close  Esc main"
            }
            (false, true) => {
                "Ctrl+Left/Right tabs  Up/Down CLI  Enter keyboard  a answer  f fail  x stop  w close  Esc main"
            }
            (false, false) => {
                "read-only: another busfactory owns it  Ctrl+Left/Right tabs  w close"
            }
        };
        canvas.put(height - 1, 0, hint, look.dim);
    }
    let question = match tabs.quitting {
        Some((_, stay)) => Some(quit_question(tabs, stay)),
        None => tabs
            .sure
            .and_then(|(ends, keep)| end_question(tabs, ends, keep)),
    };
    if let Some(lines) = question {
        dialog(&lines, canvas, look, theme);
    }
}

pub fn render(tabs: &Tabs, area: Rect, buf: &mut Buffer, theme: &Theme, now_ms: u64) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let area = area.intersection(buf.area);
    if area.width == 0 || area.height == 0 {
        return;
    }
    let look = look(theme);
    if tabs.selected() != Selected::Main {
        buf.set_style(area, look.plain);
    }
    let mut canvas = Canvas { buf, area };
    tab_bar(tabs, &mut canvas, &look, theme);
    if let Selected::Journey(id) = tabs.selected() {
        body(tabs, id, &mut canvas, &look, theme, now_ms);
    }
    if tabs.selected() == Selected::Overview {
        overview(tabs, &mut canvas, &look, theme, now_ms);
    }
}
