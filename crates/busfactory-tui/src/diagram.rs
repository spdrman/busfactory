//! The centre column drawn through rataflow (D1.1).
//!
//! This is the only file in the workspace that names `rataflow`. A fresh locked `Flow` is built
//! every frame from the same row budget the classic `ui::centre` uses, with world coordinates
//! equal to screen cells (zoom 1, no pan), so nothing here is state that can drift from the graph.

use std::cell::Cell;

use busfactory_core::state::value::{as_i64, as_list, as_str, get};
use busfactory_graph::Value;
use rataflow::{
    Edge, EdgeContent, EdgePathContext, EdgeRenderContext, Flow, Handle, HandlePosition, Node,
    NodeContent, NodeRenderContext, Palette, Path, Position, Theme as FlowTheme,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;

use crate::flowview::FlowView;
use crate::theme::Theme;
use crate::ui::{Centre, Views};
use crate::widgets::{self, CARD_W};

/// Our theme as rataflow's palette. The one place a `Color` of ours reaches rataflow, and only
/// copies: no colour literal here. `muted` is the edge and border colour, so it takes `dim_text`
/// (clears 3:1 on `bg` and `panel`); `dim` is the sampled rule colour and stays decorative.
pub fn palette(th: &Theme) -> Palette {
    Palette {
        canvas_bg: th.bg,
        surface: th.panel,
        muted: th.dim_text,
        subtle: th.dim,
        accent: th.focus,
        text: th.fg,
        success: th.ok,
        error: th.error,
    }
}

/// What a node draws. Each variant calls the widget the classic path calls, so the boxes are
/// cell for cell the same.
#[derive(Debug)]
enum Piece<'a> {
    Lead(&'a Value),
    Junction {
        v: &'a Value,
        footer: bool,
        lead: String,
    },
    Card(&'a Value),
    Return(&'a Value),
    /// A stop of a loaded route, or the lanes of a fan-out as one box (#518).
    Stop(StopBox),
}

#[derive(Debug, Default)]
struct StopBox {
    title: String,
    line: String,
    /// The state, over the bottom border.
    foot: String,
    status: String,
    critical: bool,
}

/// A piece and the theme it draws with.
#[derive(Debug)]
struct Boxed<'a> {
    piece: Piece<'a>,
    th: &'a Theme,
}

impl NodeContent for Boxed<'_> {
    fn render(&self, ctx: &NodeRenderContext, buf: &mut Buffer) {
        fn stop_box(buf: &mut Buffer, area: Rect, s: &StopBox, th: &Theme) {
            let state = match s.status.as_str() {
                "running" => th.swarm,
                "done" => th.ok,
                "failed" => th.error,
                "queued" | "skipped" | "" => th.dim_text,
                _ => th.warn,
            };
            // The critical path has its own border colour and a `*`, so colour is not the only mark.
            let border = if s.critical { th.lead } else { th.dim_text };
            let title = widgets::clip(&s.title, usize::from(area.width.saturating_sub(4)));
            let inner = widgets::padded(buf, area, &title, border, th);
            let line = widgets::clip(&s.line, usize::from(inner.width));
            widgets::put(buf, inner, 0, 0, &line, Style::new().fg(th.fg));
            if !s.foot.is_empty() {
                let foot = widgets::clip(&s.foot, usize::from(area.width.saturating_sub(4)));
                let bottom = Rect {
                    y: area.bottom().saturating_sub(1),
                    height: 1,
                    ..area
                };
                widgets::put(
                    buf,
                    bottom,
                    1,
                    0,
                    &format!(" {foot} "),
                    Style::new().fg(state),
                );
            }
        }
        let (th, area) = (self.th, ctx.area);
        // The classic frame starts with this fill; a node's scratch buffer does not.
        buf.set_style(area, Style::new().bg(th.bg).fg(th.fg));
        match &self.piece {
            Piece::Lead(v) => widgets::lead_box(buf, area, v, th),
            Piece::Junction { v, footer, lead } => {
                widgets::junction_layer(buf, area, v, th, *footer, lead)
            }
            Piece::Card(v) => widgets::card(buf, area, v, th),
            Piece::Return(v) => widgets::return_box(buf, area, v, th),
            Piece::Stop(s) => stop_box(buf, area, s, th),
        }
    }
}

/// A node at `at` (world cells, relative to the centre area's corner), `size` cells big. No
/// handle shows and nothing about it can be dragged, selected, connected or deleted.
fn node<'a>(
    id: &str,
    at: (i32, i32),
    size: (u16, u16),
    piece: Piece<'a>,
    th: &'a Theme,
) -> Node<Boxed<'a>> {
    let handles = vec![
        Handle::target(HandlePosition::Top).with_hidden(true),
        Handle::source(HandlePosition::Bottom).with_hidden(true),
    ];
    Node::new(
        id,
        (f64::from(at.0), f64::from(at.1)),
        size,
        Boxed { piece, th },
    )
    .with_handles(handles)
    .with_draggable(false)
    .with_selectable(false)
    .with_connectable(false)
    .with_deletable(false)
}

/// A connector in the classic look: a dim dotted rule with, optionally, one bright travelling
/// dot and an arrow head. Its cells are world cells, so it is the same picture at any pan.
#[derive(Debug, Default)]
pub struct Dotted {
    cells: Vec<(i32, i32)>,
    /// The stop of `cells` the bright dot is on.
    at: Option<usize>,
    dot: &'static str,
    travelling: &'static str,
    dim: Style,
    bright: Style,
    /// An arrow head drawn over whatever is there, as `ui::centre` does under the cards.
    head: Option<((i32, i32), &'static str, Style)>,
}

impl EdgeContent for Dotted {
    fn compute_path(&self, ctx: &EdgePathContext) -> Path {
        Path::straight_with_direction(ctx.from, ctx.to, ctx.source_position, ctx.target_position)
    }

    /// Blank cells only, except that the travelling dot may take the place of a plain one, so a
    /// connector never cuts through a box and two connectors share their trunk.
    fn render(&self, ctx: &EdgeRenderContext, buf: &mut Buffer) {
        let at = |(x, y): (i32, i32)| {
            let (tx, ty) = ctx.world_to_terminal(Position::new(f64::from(x), f64::from(y)));
            ctx.is_in_bounds(tx, ty).then_some((tx as u16, ty as u16))
        };
        for (i, &cell) in self.cells.iter().enumerate() {
            let Some(pos) = at(cell) else { continue };
            let here = buf[pos].symbol();
            let travelling = self.at == Some(i);
            if here == " " || (travelling && here == self.dot) {
                let (glyph, style) = if travelling {
                    (self.travelling, self.bright)
                } else {
                    (self.dot, self.dim)
                };
                buf[pos].set_symbol(glyph).set_style(style);
            }
        }
        if let Some((pos, glyph, style)) = self
            .head
            .and_then(|(cell, g, s)| at(cell).map(|p| (p, g, s)))
        {
            buf[pos].set_symbol(glyph).set_style(style);
        }
    }
}

/// A node's rect on the screen, cut to the centre area. Read back from the flow after it
/// rendered, so the hit map is where the boxes really are.
fn on_screen(flow: &Flow<Boxed<'_>, Dotted>, id: &str, area: Rect) -> Option<Rect> {
    let (l, t, r, b) = flow.node_terminal_rect(id)?;
    let clip = |v: i32, lo: u16, hi: u16| {
        u16::try_from(v.clamp(i32::from(lo), i32::from(hi))).unwrap_or(lo)
    };
    Some(Rect {
        x: clip(l, area.left(), area.right()),
        y: clip(t, area.top(), area.bottom()),
        width: clip(r, area.left(), area.right()).saturating_sub(clip(
            l,
            area.left(),
            area.right(),
        )),
        height: clip(b, area.top(), area.bottom()).saturating_sub(clip(
            t,
            area.top(),
            area.bottom(),
        )),
    })
}

/// The centre column: lead box, junction layer, assign row, cards, return box, joined by edges.
/// Same arguments and same placement as the classic `ui::centre`.
pub(crate) fn centre(
    buf: &mut Buffer,
    area: Rect,
    v: &Views,
    th: &Theme,
    (compact, first_card, tick): (bool, usize, i64),
) -> Centre {
    const W: u16 = 48;
    let narrow = |r: Rect| Rect {
        x: r.x + r.width.saturating_sub(W) / 2,
        width: r.width.min(W),
        ..r
    };
    let roomy = area.height >= 28;
    let junction_h = if compact { 5 } else { 6 };
    let y = Cell::new(area.y);
    let slot = |h: u16| {
        let r = Rect {
            y: y.get(),
            height: h.min(area.bottom().saturating_sub(y.get())),
            ..area
        };
        y.set(y.get() + h);
        r
    };
    // A cell of a connector, in world coordinates (the centre area's corner is the origin).
    let world = |x: u16, y: u16| {
        (
            i32::from(x) - i32::from(area.x),
            i32::from(y) - i32::from(area.y),
        )
    };
    let (dim, dot, travelling) = (Style::new().fg(th.dim), th.g("·"), th.g("●"));
    let connector = |cells: Vec<(i32, i32)>, at: Option<usize>, bright: Style| Dotted {
        cells,
        at,
        dot,
        travelling,
        dim,
        bright,
        head: None,
    };
    let mut c = Centre {
        cards: Vec::new(),
        lead: Rect::default(),
        ret: Rect::default(),
    };
    let mut nodes: Vec<Node<Boxed<'_>>> = Vec::new();
    let mut edges: Vec<Edge<Dotted>> = Vec::new();
    let lead_label = get(v.lead, "model_label")
        .and_then(as_str)
        .unwrap_or("")
        .to_owned();

    let lead = slot(4);
    let has_lead = lead.height > 0;
    if has_lead {
        c.lead = narrow(lead);
        nodes.push(node(
            "lead",
            world(c.lead.x, c.lead.y),
            (c.lead.width, c.lead.height),
            Piece::Lead(v.lead),
            th,
        ));
    }
    let gap = if roomy { Some(slot(2)) } else { None };
    let junction = narrow(slot(junction_h));
    let has_junction = junction.height > 0;
    if has_junction {
        nodes.push(node(
            "junction",
            world(junction.x, junction.y),
            (junction.width, junction.height),
            Piece::Junction {
                v: v.junction,
                footer: !compact,
                lead: lead_label,
            },
            th,
        ));
    }
    if let Some(gap) = gap.filter(|g| g.height > 0 && has_lead && has_junction) {
        // The lead's orange dot travels down to the junction layer.
        let x = narrow(gap).x + narrow(gap).width / 2;
        let at = usize::try_from(tick.rem_euclid(2)).unwrap_or(0);
        let cells = vec![world(x, gap.y), world(x, gap.y + 1)];
        edges.push(
            Edge::new("lead-junction", "lead", "junction").with_content(connector(
                cells,
                Some(at),
                Style::new().fg(th.lead),
            )),
        );
    }
    if roomy {
        let r = slot(1);
        if r.height > 0 {
            widgets::assign_label(buf, r, v.assign, th);
        }
    }
    let connector_y = y.get();
    if roomy {
        slot(2);
    }
    let cards_h = area.bottom().saturating_sub(y.get()).min(8);
    let cards_top = y.get();
    let cards_area = slot(cards_h);
    let all = as_list(v.cards);
    let planned = if cards_area.height > 0 {
        widgets::card_rects(cards_area, all.len(), first_card)
    } else {
        Vec::new()
    };
    // Every card whose box reaches into the column, at the stride the window uses: the window's own
    // are where the classic row puts them, the others sit beside it and come in by panning.
    let mut shown: Vec<(usize, i32)> = Vec::new();
    if let Some(&(first, base)) = planned.first() {
        let (bx, by) = world(base.x, base.y);
        for (j, card) in all.iter().enumerate() {
            let x = bx + (j as i32 - first as i32) * i32::from(CARD_W + 1);
            if x + i32::from(CARD_W) > 0 && x < i32::from(area.width) {
                shown.push((j, x));
                nodes.push(node(
                    &format!("card:{j}"),
                    (x, by),
                    (CARD_W, base.height),
                    Piece::Card(card),
                    th,
                ));
            }
        }
    }
    if let (Some((first, _)), Some((last, _))) = (planned.first(), planned.last()) {
        let card_h = cards_area.height.min(7);
        if cards_area.height > card_h {
            let row = Rect {
                y: cards_area.y + card_h,
                height: 1,
                ..cards_area
            };
            widgets::card_counts(buf, row, th, (*first, last + 1, all.len()));
        }
    }
    let mut ret_planned = None;
    if roomy {
        y.set(y.get().max(cards_top + cards_h + 2));
        let r = narrow(slot(3));
        if r.height > 0 {
            nodes.push(node(
                "return",
                world(r.x, r.y),
                (r.width, r.height),
                Piece::Return(v.ret),
                th,
            ));
            ret_planned = Some(r);
        }
    }
    if roomy && has_junction && !shown.is_empty() {
        // The junction splits into one dotted path per card, a dot travelling down each working one.
        let mid = narrow(Rect {
            y: connector_y,
            height: 1,
            ..area
        });
        let (xc, cy) = world(mid.x + mid.width / 2, connector_y);
        let offsets = as_list(get(v.assign, "connectors").unwrap_or(&Value::Null));
        let centre_of = |x: i32| x + i32::from(CARD_W / 2);
        for &(j, x) in &shown {
            let xi = centre_of(x);
            let mut path = vec![(xc, cy), (xc, cy + 1)];
            let across: Vec<i32> = if xi >= xc {
                (xc + 1..=xi).collect()
            } else {
                (xi..xc).rev().collect()
            };
            path.extend(across.into_iter().map(|x| (x, cy + 1)));
            let at = offsets
                .get(j)
                .and_then(as_i64)
                .filter(|o| *o >= 0)
                .map(|o| usize::try_from(o).unwrap_or(0) % path.len());
            edges.push(
                Edge::new(
                    format!("junction-card:{j}"),
                    "junction",
                    format!("card:{j}"),
                )
                .with_content(connector(path, at, Style::new().fg(th.swarm))),
            );
        }
        // Below the cards the paths merge into one arrow at the return box; its head pulses
        // while a result is on its way.
        let merge = cards_top + cards_h;
        if merge + 3 <= area.bottom() && ret_planned.is_some() {
            let xs: Vec<i32> = shown.iter().map(|&(_, x)| centre_of(x)).collect();
            let (lo, hi) = (
                xs.iter().copied().min().unwrap_or(xc),
                xs.iter().copied().max().unwrap_or(xc),
            );
            let pulse = matches!(get(v.ret, "pulse"), Some(Value::Bool(true)));
            let head = if pulse && (tick / 4) % 2 != 0 {
                Style::new().fg(th.dim_text)
            } else {
                Style::new().fg(th.lead).add_modifier(Modifier::BOLD)
            };
            let my = i32::from(merge) - i32::from(area.y);
            let mut merged = connector((lo..=hi).map(|x| (x, my)).collect(), None, dim);
            merged.head = Some(((xc, my + 1), th.g("▾"), head));
            edges.push(
                Edge::new("cards-return", format!("card:{}", shown[0].0), "return")
                    .with_content(merged),
            );
        }
    }
    let Ok(flow) = Flow::with_graph(nodes, edges) else {
        return c;
    };
    let mut flow = flow
        .with_locked(true)
        .with_theme(FlowTheme::Custom(palette(th)));
    (&mut flow).render(area, buf);
    // The hit map and the rings follow the boxes where the flow put them.
    if has_lead {
        c.lead = on_screen(&flow, "lead", area).unwrap_or(c.lead);
    }
    c.ret = ret_planned.map_or(c.ret, |r| on_screen(&flow, "return", area).unwrap_or(r));
    c.cards = shown
        .iter()
        .filter_map(|&(j, _)| {
            on_screen(&flow, &format!("card:{j}"), area)
                .filter(|r| r.width > 0)
                .map(|r| (j, r))
        })
        .collect();
    c
}

/// One box of the diagram: a stop, or all the lanes of a fan-out.
struct Unit {
    members: Vec<usize>,
    /// (group, lane) of a stop of an opened fan-out.
    lane: Option<(usize, usize)>,
    level: usize,
    /// Where it was put: row, left column (relative to the area) and width.
    row: usize,
    x: i32,
    w: i32,
}

fn time_in_state(since_ms: u64) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    let secs = now.saturating_sub(since_ms) / 1000;
    Some(match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h", secs / 3600),
    })
}

fn routing_matrix(
    buf: &mut Buffer,
    area: Rect,
    view: &FlowView,
    matrix: &busfactory_core::route::matrix::Matrix,
    th: &Theme,
) {
    let lines = matrix.render(view.expanded);
    let fit = usize::from(area.height.saturating_sub(1)).max(1);
    let first = view
        .scroll
        .unwrap_or(0)
        .min(lines.len().saturating_sub(fit));
    view.drawn.set((first, lines.len(), fit));
    let head = Rect { height: 1, ..area };
    let about = format!(
        "route {} {} placement matrix {} Ctrl+R diagram",
        view.name,
        th.g("·"),
        th.g("·")
    );
    widgets::put(
        buf,
        head,
        1,
        0,
        &about,
        Style::new().fg(th.fg).add_modifier(Modifier::BOLD),
    );
    for (y, line) in lines.iter().skip(first).take(fit).enumerate() {
        let cleaned = busfactory_core::attach::clean(line, 400, false);
        let style = if line.starts_with(' ') || line.starts_with("pool:") {
            Style::new().fg(th.dim_text)
        } else {
            Style::new().fg(th.fg)
        };
        widgets::put(buf, area, 1, y as u16 + 1, &cleaned, style);
    }
}

/// The loaded route in the centre column (#518): its stops as boxes in rows by how far they are
/// from the start, its connections as connections, built with the same `Flow` and `Connection` as the dashboard's
/// own diagram. Rows that do not fit are scrolled to, never cut.
pub(crate) fn route(buf: &mut Buffer, area: Rect, view: &FlowView, th: &Theme) {
    /// Rows of a stop box and the blank row under it, which the connections run through.
    const BOX_H: i32 = 3;
    const PITCH: i32 = BOX_H + 1;
    /// Columns kept free on each side for the connections that skip rows or go back.
    const GUTTER: u16 = 4;
    /// What a box says.
    fn stop_text(view: &FlowView, u: &Unit) -> StopBox {
        let on_path = u.members.iter().any(|m| view.path.contains(m));
        let mark = if on_path { "* " } else { "" };
        let status = |m: usize| view.stops[m].status.as_deref().unwrap_or("");
        let glyph = |s: &str| match s {
            "running" => "●",
            "done" => "✓",
            "failed" => "✗",
            "queued" => "◌",
            _ => "·",
        };
        if let [m] = u.members[..] {
            let stop = &view.stops[m];
            let s = status(m);
            let mut foot = match (&stop.session, s) {
                (_, "") => String::new(),
                (Some(session), _) => format!("{s} on {session}"),
                (None, _) => s.to_owned(),
            };
            if let Some(ago) = stop
                .since_ms
                .filter(|_| !foot.is_empty())
                .and_then(time_in_state)
            {
                foot = format!("{foot} · {ago}");
            }
            if stop.attempts > 1 && !foot.is_empty() {
                foot = format!("{foot} · retried {}", stop.attempts - 1);
            }
            return StopBox {
                title: format!("{mark}{}", stop.key),
                line: format!("{} · {}", stop.driver, stop.model),
                foot: if foot.is_empty() {
                    foot
                } else {
                    format!("{} {foot}", glyph(s))
                },
                status: s.to_owned(),
                critical: on_path,
            };
        }
        let uniq = |f: fn(&crate::flowview::Stop) -> &str| {
            let all: std::collections::BTreeSet<&str> =
                u.members.iter().map(|&m| f(&view.stops[m])).collect();
            all.into_iter().collect::<Vec<_>>().join(", ")
        };
        let group = view.groups.iter().find(|g| g.lanes.concat() == u.members);
        let first = &view.stops[u.members[0]].key;
        let last = &view.stops[*u.members.last().unwrap_or(&u.members[0])].key;
        // The worst or busiest state of the lanes colours the box.
        let state = ["failed", "running", "held", "queued", "done"]
            .into_iter()
            .find(|s| u.members.iter().any(|&m| status(m) == *s))
            .unwrap_or("");
        let counts: Vec<String> = ["running", "done", "failed", "held", "queued"]
            .into_iter()
            .filter_map(|s| {
                let n = u.members.iter().filter(|&&m| status(m) == s).count();
                (n > 0).then(|| format!("{} {n} {s}", glyph(s)))
            })
            .collect();
        StopBox {
            title: format!(
                "{mark}{first} to {last}: {} stops, {} at once",
                u.members.len(),
                group.map_or(1, |g| g.at_once)
            ),
            line: format!("{} · {}", uniq(|s| &s.driver), uniq(|s| &s.model)),
            foot: counts.join(", "),
            status: state.to_owned(),
            critical: on_path,
        }
    }

    if area.height < 4 || area.width < 2 * GUTTER + 20 {
        return;
    }
    if let Some(chart) = view.chart.as_ref().filter(|_| view.timeline) {
        let head = Rect { height: 1, ..area };
        let about = format!(
            "route {} {} timeline {} Ctrl+T diagram",
            view.name,
            th.g("·"),
            th.g("·")
        );
        widgets::put(
            buf,
            head,
            1,
            0,
            &about,
            Style::new().fg(th.fg).add_modifier(Modifier::BOLD),
        );
        let body = Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width - 2,
            height: area.height - 1,
        };
        crate::timeline::draw(buf, body, chart, th);
        return;
    }
    if view.routing {
        if let Some(matrix) = &view.matrix {
            routing_matrix(buf, area, view, matrix, th);
            return;
        }
    }
    let inner_w = i32::from(area.width - 2 * GUTTER);
    let per_row = usize::try_from((inner_w + 2) / 20).unwrap_or(1).clamp(1, 4);

    // The boxes: a fan-out is one box until it is opened.
    let mut units: Vec<Unit> = Vec::new();
    let mut unit_of = vec![usize::MAX; view.stops.len()];
    for i in 0..view.stops.len() {
        if unit_of[i] != usize::MAX {
            continue;
        }
        let found = view.groups.iter().enumerate().find_map(|(g, group)| {
            group
                .lanes
                .iter()
                .position(|l| l.contains(&i))
                .map(|l| (g, l))
        });
        let (members, lane) = match found {
            Some((g, _)) if !view.expanded => (view.groups[g].lanes.concat(), None),
            other => (vec![i], other),
        };
        for &m in &members {
            unit_of[m] = units.len();
        }
        units.push(Unit {
            members,
            lane,
            level: 0,
            row: 0,
            x: 0,
            w: 0,
        });
    }

    // The connections between boxes, one per pair.
    let mut connections: Vec<(usize, usize, Option<&str>, Option<u64>)> = Vec::new();
    for l in &view.links {
        let (a, b) = (unit_of[l.from], unit_of[l.to]);
        if (a != b || l.times.is_some())
            && !connections
                .iter()
                .any(|r| (r.0, r.1, r.3.is_some()) == (a, b, l.times.is_some()))
        {
            connections.push((a, b, l.when.as_deref(), l.times));
        }
    }
    // Longest path from the start. A lane stays on its head's level, as it is drawn across.
    let same_lane = |a: &Unit, b: &Unit| a.lane.is_some() && a.lane == b.lane;
    for _ in 0..units.len() {
        let mut moved = false;
        for &(a, b, _, times) in &connections {
            let level = units[a].level + usize::from(!same_lane(&units[a], &units[b]));
            if times.is_none() && level > units[b].level && level <= units.len() {
                units[b].level = level;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }

    // Rows: the lanes of an opened fan-out go across, one a row; other boxes share their level's.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by_key(|&u| (units[u].level, units[u].lane, u));
    let mut at = 0;
    while at < order.len() {
        let first = &units[order[at]];
        let (level, lane) = (first.level, first.lane);
        let n = order[at..]
            .iter()
            .take_while(|&&u| units[u].level == level && units[u].lane == lane)
            .count();
        for chunk in order[at..at + n].chunks(per_row) {
            rows.push(chunk.to_vec());
        }
        at += n;
    }
    let longest_lane = view
        .groups
        .iter()
        .flat_map(|g| g.lanes.iter().map(Vec::len))
        .max()
        .unwrap_or(1)
        .min(per_row)
        .max(1) as i32;
    for (r, row) in rows.iter().enumerate() {
        let in_lane = units[row[0]].lane.is_some();
        let slots = if in_lane {
            longest_lane
        } else {
            row.len() as i32
        };
        let most = if slots == 1 { 56 } else { 44 };
        let w = ((inner_w - (slots - 1) * 2) / slots).min(most);
        let total = slots * w + (slots - 1) * 2;
        let left = i32::from(GUTTER) + (inner_w - total) / 2;
        for (i, &u) in row.iter().enumerate() {
            (units[u].row, units[u].x, units[u].w) = (r, left + i as i32 * (w + 2), w);
        }
    }

    // The rows that fit under the heading, and the first of them.
    let fit = usize::try_from(i32::from(area.height) / PITCH).unwrap_or(0);
    let working = |u: &Unit| {
        u.members
            .iter()
            .any(|&m| view.stops[m].status.as_deref() == Some("running"))
    };
    let first = view
        .scroll
        .unwrap_or_else(|| {
            units
                .iter()
                .filter(|u| working(u))
                .map(|u| u.row)
                .min()
                .map_or(0, |r| r.saturating_sub(1))
        })
        .min(rows.len().saturating_sub(fit));
    view.drawn.set((first, rows.len(), fit));
    let top_of = |row: usize| 1 + (row as i32 - first as i32) * PITCH;
    let shown = |row: usize| row >= first && row < first + fit;

    let mut nodes: Vec<Node<Boxed<'_>>> = Vec::new();
    for (n, u) in units.iter().enumerate() {
        let y = if shown(u.row) { top_of(u.row) } else { 10_000 };
        nodes.push(node(
            &format!("u{n}"),
            (u.x, y),
            (u.w as u16, BOX_H as u16),
            Piece::Stop(stop_text(view, u)),
            th,
        ));
    }

    let on_path = |a: &Unit, b: &Unit| {
        view.path
            .windows(2)
            .any(|p| a.members.contains(&p[0]) && b.members.contains(&p[1]))
    };
    let visible = |(x, y): (i32, i32)| {
        y >= 1 && y < i32::from(area.height) && x >= 0 && x < i32::from(area.width)
    };
    // Cells of a rule from one corner to the next, both included.
    let walk = |corners: &[(i32, i32)]| {
        let mut cells = vec![corners[0]];
        for pair in corners.windows(2) {
            let (mut p, q) = (pair[0], pair[1]);
            while p != q {
                p = (p.0 + (q.0 - p.0).signum(), p.1 + (q.1 - p.1).signum());
                if cells.last() != Some(&p) {
                    cells.push(p);
                }
            }
        }
        cells.retain(|&c| visible(c));
        cells
    };
    let mut edges: Vec<Edge<Dotted>> = Vec::new();
    // The conditions: (row, y, column, whether the text ends there rather than starts, text).
    let mut labels: Vec<(usize, i32, i32, bool, String)> = Vec::new();
    let (mut lefts, mut rights) = (0, 0);
    let right_edge = i32::from(area.width) - 1;
    for (n, &(a, b, when, times)) in connections.iter().enumerate() {
        let (from, to) = (&units[a], &units[b]);
        let (ya, yb) = (top_of(from.row), top_of(to.row));
        let (mid_a, mid_b) = (ya + 1, yb + 1);
        let (cx_a, cx_b) = (from.x + from.w / 2, to.x + to.w / 2);
        let said = match (times, when) {
            (Some(k), Some(w)) => Some(format!("x{k} if {w}")),
            (Some(k), None) => Some(format!("x{k}")),
            (None, Some(w)) => Some(format!("if {w}")),
            (None, None) => None,
        };
        let (corners, head) = if times.is_some() || to.row < from.row {
            let gx = right_edge - 1 - rights % 3;
            rights += 1;
            if let Some(said) = said {
                labels.push((from.row, ya + BOX_H, right_edge - 4, true, said));
            }
            // It leaves from underneath, so it does not read as an edge to a box alongside.
            let leave = (cx_a + 2, ya + BOX_H);
            let end = (to.x + to.w, mid_b);
            (vec![leave, (gx, leave.1), (gx, mid_b), end], (end, "◂"))
        } else if to.row == from.row {
            let end = (to.x - 1, mid_b);
            (vec![(from.x + from.w, mid_a), end], (end, "▸"))
        } else if to.row == from.row + 1 && to.lane.is_none() && from.lane.is_none() {
            let g = ya + BOX_H;
            if let Some(said) = said {
                // On the outer side of the arrow, so it never sits on the rule.
                let before = cx_b < cx_a || cx_b + 2 + said.chars().count() as i32 > right_edge;
                let x = if before { cx_b - 1 } else { cx_b + 2 };
                labels.push((from.row, g, x, before, said));
            }
            (vec![(cx_a, g), (cx_b, g)], ((cx_b, g), "▾"))
        } else {
            // Past other rows: down a side column. A lane's end joins on the right, the rest go
            // on the left, which is where the lane heads are entered from.
            let tail = from.lane.is_some();
            let (gx, start) = if tail {
                rights += 1;
                (
                    right_edge - 1,
                    vec![(from.x + from.w, mid_a), (right_edge - 1, mid_a)],
                )
            } else {
                let gx = i32::from(GUTTER) - 2 - lefts % 2;
                if to.lane.is_none() {
                    lefts += 1;
                }
                let gx = if to.lane.is_some() { 1 } else { gx };
                (gx, vec![(cx_a, ya + BOX_H), (gx, ya + BOX_H)])
            };
            let mut corners = start;
            let head = if to.lane.is_some() {
                let end = (to.x - 1, mid_b);
                corners.extend([(gx, mid_b), end]);
                (end, "▸")
            } else {
                let end = (cx_b, yb - 1);
                corners.extend([(gx, yb - 1), end]);
                (end, "▾")
            };
            if let Some(said) = said {
                let before =
                    to.lane.is_none() && cx_b + 2 + said.chars().count() as i32 > right_edge;
                let x = if to.lane.is_some() {
                    to.x
                } else if before {
                    cx_b - 1
                } else {
                    cx_b + 2
                };
                labels.push((to.row, yb - 1, x, before, said));
            }
            (corners, head)
        };
        let bright = if on_path(from, to) { th.lead } else { th.fg };
        let rule = if on_path(from, to) {
            th.lead
        } else {
            th.dim_text
        };
        let glyph_at = visible(head.0).then(|| (head.0, th.g(head.1), Style::new().fg(bright)));
        edges.push(
            Edge::new(format!("r{n}"), format!("u{a}"), format!("u{b}")).with_content(Dotted {
                cells: walk(&corners),
                at: None,
                dot: th.g("·"),
                travelling: th.g("●"),
                dim: Style::new().fg(rule),
                bright: Style::new().fg(bright),
                head: glyph_at,
            }),
        );
    }
    let Ok(flow) = Flow::with_graph(nodes, edges) else {
        return;
    };
    let mut flow = flow
        .with_locked(true)
        .with_theme(FlowTheme::Custom(palette(th)));
    (&mut flow).render(area, buf);

    // The conditions go on blank cells and over the plain dots of a rule.
    for (row, y, column, ends, text) in labels {
        if !shown(row) || !visible((0, y)) {
            continue;
        }
        let len = text.chars().count() as i32;
        let from = if ends { column - len } else { column };
        for (x, c) in (from.max(0)..right_edge).zip(text.chars()) {
            let cell = &mut buf[(area.x + x as u16, area.y + y as u16)];
            if cell.symbol() != " " && cell.symbol() != th.g("·") {
                break;
            }
            cell.set_char(c).set_style(Style::new().fg(th.dim_text));
        }
    }

    let name = format!("route {}", view.name);
    let keys = !view.pinned || view.focused;
    let head = Rect { height: 1, ..area };
    let x = widgets::put(
        buf,
        head,
        1,
        0,
        &name,
        Style::new().fg(th.fg).add_modifier(Modifier::BOLD),
    );
    let mut about = String::new();
    if let Some(state) = &view.state {
        about.push_str(&format!(" {} {state}", th.g("·")));
    }
    if view.pinned {
        let focus = if view.focused { ", focused" } else { "" };
        // How to leave it comes first: a narrow column cuts the end of this line (#539).
        about.push_str(&format!(" {} pinned{focus}", th.g("·")));
        about.push_str(&format!(" {} /route unpin", th.g("·")));
        if view.focused {
            about.push_str(&format!(" {} Esc leaves", th.g("·")));
        } else {
            about.push_str(&format!(" {} F6 focus, F7 folds", th.g("·")));
        }
    }
    if rows.len() > fit {
        about.push_str(&format!(
            " {} rows {}-{} of {}{}",
            th.g("·"),
            first + 1,
            (first + fit).min(rows.len()),
            rows.len(),
            if keys { ", PgUp/PgDn" } else { "" }
        ));
    }
    if !view.groups.is_empty() && keys {
        about.push_str(&format!(" {} Ctrl+O lanes", th.g("·")));
    }
    if !view.pinned {
        about.push_str(&format!(" {} Esc", th.g("·")));
    }
    // A part that does not fit is left out whole, so the line never ends mid-word (#539).
    let sep = format!(" {} ", th.g("·"));
    while about.chars().count() > usize::from(head.width.saturating_sub(x)) {
        let Some(cut) = about.rfind(&sep) else { break };
        about.truncate(cut);
    }
    widgets::put(buf, head, x, 0, &about, Style::new().fg(th.dim_text));
}
