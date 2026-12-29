use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::{Frame, Terminal};

use crate::exit::Res;
use crate::state::State;
use crate::view::{overview, Overview};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Theme {
    Dark,
    Light,
}

pub struct Palette {
    pub bg: [u8; 3],
    pub fg: [u8; 3],
    pub muted: [u8; 3],
    pub ok: [u8; 3],
    pub warn: [u8; 3],
    pub bad: [u8; 3],
    pub select_bg: [u8; 3],
    pub select_fg: [u8; 3],
    pub border: [u8; 3],
}

impl Theme {
    pub fn palette(self) -> Palette {
        match self {
            Theme::Dark => Palette {
                bg: [0x1e, 0x1e, 0x1e],
                fg: [0xe6, 0xe6, 0xe6],
                muted: [0xa8, 0xa8, 0xa8],
                ok: [0x7e, 0xe7, 0x87],
                warn: [0xff, 0xb8, 0x6c],
                bad: [0xff, 0x8a, 0x80],
                select_bg: [0x26, 0x4f, 0x78],
                select_fg: [0xff, 0xff, 0xff],
                border: [0x8a, 0x8a, 0x8a],
            },
            Theme::Light => Palette {
                bg: [0xff, 0xff, 0xff],
                fg: [0x1f, 0x23, 0x28],
                muted: [0x57, 0x60, 0x6a],
                ok: [0x1a, 0x7f, 0x37],
                warn: [0x8a, 0x5a, 0x00],
                bad: [0xb4, 0x23, 0x18],
                select_bg: [0x0b, 0x5c, 0xad],
                select_fg: [0xff, 0xff, 0xff],
                border: [0x6e, 0x77, 0x81],
            },
        }
    }
}

pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let luminance = |c: [u8; 3]| {
        let channel = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
    };
    let (high, low) = (
        luminance(a).max(luminance(b)),
        luminance(a).min(luminance(b)),
    );
    (high + 0.05) / (low + 0.05)
}

fn rgb(c: [u8; 3]) -> Color {
    Color::Rgb(c[0], c[1], c[2])
}

fn fit(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        format!("{text}{}", " ".repeat(width - count))
    } else if width == 0 {
        String::new()
    } else {
        let mut cut: String = text.chars().take(width - 1).collect();
        cut.push('\u{2026}');
        cut
    }
}

fn short(id: &str) -> &str {
    &id[id.len().saturating_sub(8)..]
}

fn render(frame: &mut Frame, view: &Overview, theme: Theme, selected: usize) {
    let p = theme.palette();
    let base = Style::default().fg(rgb(p.fg)).bg(rgb(p.bg));
    let area = frame.area();
    frame.render_widget(Block::default().style(base), area);
    let hosts_lines: Vec<Line> = if view.hosts.is_empty() {
        vec![Line::styled(
            "no host has been probed yet; run rigyard hosts probe",
            Style::default().fg(rgb(p.warn)),
        )]
    } else {
        view.hosts
            .iter()
            .flat_map(|host| {
                let mut lines = vec![
                    Line::from(vec![
                        Span::styled(host.aliases.join(","), Style::default().fg(rgb(p.fg))),
                        Span::styled(
                            format!("  ({})  ", host.host_id.chars().take(8).collect::<String>()),
                            Style::default().fg(rgb(p.muted)),
                        ),
                        Span::styled(
                            format!("{} of {} slots in use", host.slots_in_use, host.slots_limit),
                            Style::default().fg(rgb(p.fg)),
                        ),
                    ]),
                    Line::styled(
                        format!(
                            "CPUs: {} free of {}   memory: {} free of {}",
                            host.cpus_free, host.cpus_total, host.memory_free, host.memory_total
                        ),
                        Style::default().fg(rgb(p.fg)),
                    ),
                ];
                if let Some(blocked) = &host.blocked {
                    lines.push(Line::styled(
                        format!("blocked: {blocked}"),
                        Style::default().fg(rgb(p.bad)),
                    ));
                }
                for held in &host.reservations {
                    lines.push(Line::styled(
                        format!(
                            "holds {}  {}  {}  {}",
                            short(&held.job_id),
                            held.project,
                            held.cpus,
                            held.memory
                        ),
                        Style::default().fg(rgb(p.muted)),
                    ));
                }
                lines
            })
            .collect()
    };
    let hosts_height = u16::try_from(hosts_lines.len() + 2).unwrap_or(u16::MAX);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(hosts_height.min(area.height.saturating_sub(7))),
        Constraint::Length(1),
    ])
    .split(area);

    let c = &view.counts;
    frame.render_widget(
        Paragraph::new(format!(
            " rigyard   queued {}   running {}   held {}   settled {}   tick {}",
            c.queued, c.running, c.held, c.settled, view.tick
        ))
        .style(base),
        rows[0],
    );

    let jobs_block = Block::bordered()
        .title(" Jobs ")
        .border_style(Style::default().fg(rgb(p.border)))
        .style(base);
    let inner = jobs_block.inner(rows[1]);
    frame.render_widget(jobs_block, rows[1]);
    let width = usize::from(inner.width);
    let wide = width >= 100;
    let project_width = if wide { 16 } else { 12 };
    let fixed = 2 + 8 + 1 + 11 + 1 + project_width + 1 + if wide { 9 + 1 + 8 + 1 } else { 0 };
    let rest = width.saturating_sub(fixed);
    let mut lines = vec![Line::styled(
        format!(
            "  {} {} {} {}{}",
            fit("ID", 8),
            fit("STATE", 11),
            fit("PROJECT", project_width),
            if wide {
                format!("{} {} ", fit("CPUS", 9), fit("MEMORY", 8))
            } else {
                String::new()
            },
            fit("REASON OR COMMAND", rest)
        ),
        Style::default().fg(rgb(p.muted)),
    )];
    if view.jobs.is_empty() {
        lines.push(Line::styled(
            "no jobs yet",
            Style::default().fg(rgb(p.muted)),
        ));
    }
    let selected = selected.min(view.jobs.len().saturating_sub(1));
    let visible = usize::from(inner.height).saturating_sub(1).max(1);
    let start = (selected + 1).saturating_sub(visible);
    for (i, job) in view.jobs.iter().enumerate().skip(start).take(visible) {
        let marker = if i == selected { "> " } else { "  " };
        let text = format!(
            "{marker}{} {} {} {}{}",
            fit(short(&job.job_id), 8),
            fit(&job.state, 11),
            fit(&job.project, project_width),
            if wide {
                format!("{} {} ", fit(&job.cpus, 9), fit(&job.memory, 8))
            } else {
                String::new()
            },
            fit(
                &{
                    match job.state.as_str() {
                        "queued" => job.reason.clone().unwrap_or_else(|| "queued".into()),
                        "refused" => job.refusals.first().cloned().unwrap_or_default(),
                        "unknown" => job
                            .detail
                            .clone()
                            .unwrap_or_else(|| "the end of the job is not proven".into()),
                        _ => {
                            let command = job.command.join(" ");
                            match (job.exit_code, job.signal) {
                                (Some(code), _) if code != 0 => format!("{command} (exit {code})"),
                                (_, Some(signal)) => format!("{command} (signal {signal})"),
                                _ => command,
                            }
                        }
                    }
                },
                rest
            )
        );
        let style = if i == selected {
            Style::default().fg(rgb(p.select_fg)).bg(rgb(p.select_bg))
        } else {
            Style::default().fg(rgb(match job.state.as_str() {
                "queued" | "unknown" => p.warn,
                "running" | "dispatching" | "succeeded" => p.ok,
                "cancelled" => p.muted,
                _ => p.bad,
            }))
        };
        lines.push(Line::styled(text, style));
    }
    frame.render_widget(Paragraph::new(lines).style(base), inner);

    let hosts_block = Block::bordered()
        .title(" Hosts and reservations ")
        .border_style(Style::default().fg(rgb(p.border)))
        .style(base);
    let hosts_inner = hosts_block.inner(rows[2]);
    frame.render_widget(hosts_block, rows[2]);
    frame.render_widget(Paragraph::new(hosts_lines).style(base), hosts_inner);

    frame.render_widget(
        Paragraph::new(" q quit   r refresh   up and down select")
            .style(Style::default().fg(rgb(p.muted)).bg(rgb(p.bg))),
        rows[3],
    );
}

pub fn draw(view: &Overview, theme: Theme, width: u16, height: u16, selected: usize) -> Buffer {
    let mut terminal =
        Terminal::new(TestBackend::new(width, height)).expect("a test terminal always starts");
    terminal
        .draw(|frame| render(frame, view, theme, selected))
        .expect("drawing to a test terminal never fails");
    terminal.backend().buffer().clone()
}

pub fn text(buffer: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let line: String = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

pub fn run(state: &State, theme: Theme) -> Res<()> {
    let mut terminal = ratatui::init();
    let mut selected = 0usize;
    let outcome = (|| -> Res<()> {
        loop {
            let view = overview(state, 200)?;
            terminal.draw(|frame| render(frame, &view, theme, selected))?;
            if event::poll(Duration::from_millis(500))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        KeyCode::Down | KeyCode::Char('j') => selected += 1,
                        KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                        _ => {}
                    }
                }
            }
        }
    })();
    ratatui::restore();
    outcome
}
