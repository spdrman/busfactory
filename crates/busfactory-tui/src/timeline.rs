use busfactory_core::workflow::timeline::{Kind, Segment, Timeline};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::Theme;

pub fn bar(seg: &Segment, wall_ms: u64, width: u16) -> (u16, u16) {
    let wall = wall_ms.max(1) as u128;
    let cell = |ms: u64| (ms as u128 * u128::from(width)).min(wall * u128::from(width));
    let x0 = (cell(seg.start_ms) / wall) as u16;
    let x1 = cell(seg.end_ms).div_ceil(wall) as u16;
    let x0 = x0.min(width.saturating_sub(1));
    (x0, x1.max(x0 + 1).min(width))
}

fn seconds(ms: u64) -> String {
    format!("{}.{}s", ms / 1000, ms % 1000 / 100)
}

pub fn draw(buf: &mut Buffer, area: Rect, tl: &Timeline, th: &Theme) {
    if area.height < 2 || area.width < 8 {
        return;
    }
    let name = tl
        .rows
        .iter()
        .map(|r| r.step.chars().count())
        .max()
        .unwrap_or(0)
        .min(16);
    let label = (name + 3) as u16;
    let width = area.width.saturating_sub(label);
    let bars = area.x + label;
    for (i, row) in tl
        .rows
        .iter()
        .take(usize::from(area.height - 2))
        .enumerate()
    {
        let y = area.y + i as u16;
        let shown: String = row.step.chars().take(16).collect();
        let marker = if row.critical { th.g("◆") } else { " " };
        let style = if row.critical {
            Style::new().fg(th.highlight).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(th.fg)
        };
        buf.set_string(area.x, y, format!("{marker} {shown}"), style);
        for seg in &row.segments {
            let (x0, x1) = bar(seg, tl.totals.wall_ms, width);
            let (glyph, color) = match (seg.kind, seg.failed, seg.attempt > 1) {
                (Kind::Queue, ..) => ("░", th.dim_text),
                (Kind::Gate, ..) => ("▒", th.warn),
                (Kind::Run, true, _) => ("█", th.error),
                (Kind::Run, false, true) => ("▓", th.swarm),
                (Kind::Run, false, false) => ("█", th.swarm),
            };
            for x in x0..x1 {
                buf[(bars + x, y)].set_symbol(glyph).set_fg(color);
            }
            if seg.open {
                buf[(bars + x1 - 1, y)].set_symbol("▸");
            }
        }
    }
    let mut y = area.y + tl.rows.len().min(usize::from(area.height - 2)) as u16;
    for row in tl.rows.iter().filter(|r| r.telemetry.is_some()) {
        if y >= area.bottom() - 2 {
            break;
        }
        let text = format!(
            "  {}: {}",
            row.step,
            row.telemetry.as_deref().unwrap_or_default()
        );
        buf.set_string(area.x, y, text, Style::new().fg(th.dim_text));
        y += 1;
    }
    let t = &tl.totals;
    let legend = format!(
        "░ queued  ▒ held  █ run  ▓ retry  {} critical path",
        th.g("◆")
    );
    buf.set_string(
        area.x,
        area.bottom() - 2,
        legend,
        Style::new().fg(th.dim_text),
    );
    let totals = format!(
        "wall {}  steps {}  parallel {} of {} wide",
        seconds(t.wall_ms),
        seconds(t.step_ms),
        t.parallel,
        t.widest
    );
    buf.set_string(area.x, area.bottom() - 1, totals, Style::new().fg(th.fg));
}
