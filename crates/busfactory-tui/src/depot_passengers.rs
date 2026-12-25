use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::api::MAX_WAIT_MS;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerState, TicketId, TripId};
use busfactory_trace::view::clean;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use tokio::sync::mpsc;

use crate::depot::{ago, short_id, state_colour, Lines, Update};
use crate::theme::Theme;
use crate::widgets::{clip, put};

const RECONNECT: Duration = Duration::from_secs(60);
const MIN_ASK: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub passenger: TicketId,
    pub trip: TripId,
    pub origin: String,
    pub profile: String,
    pub argv: Vec<String>,
    pub workspace: String,
}

#[derive(Debug)]
struct Row {
    entry: Entry,
    state: PassengerState,
    since_ms: u64,
    reason: Option<String>,
    lost: Option<String>,
}

#[derive(Debug, Default)]
pub struct Passengers {
    rows: Vec<Row>,
}

impl Passengers {
    pub fn register(&mut self, entry: Entry, now_ms: u64) {
        if self
            .rows
            .iter()
            .any(|r| r.entry.passenger == entry.passenger)
        {
            return;
        }
        self.rows.push(Row {
            entry,
            state: PassengerState::Queued,
            since_ms: now_ms,
            reason: None,
            lost: None,
        });
    }

    pub fn observe(
        &mut self,
        passenger: TicketId,
        seen: Result<(PassengerState, Option<String>), DepotError>,
        now_ms: u64,
    ) {
        let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.entry.passenger == passenger)
        else {
            return;
        };
        match seen {
            Ok((state, reason)) => {
                if row.state != state {
                    row.state = state;
                    row.since_ms = now_ms;
                }
                row.reason = reason;
                row.lost = None;
            }
            Err(e) => row.lost = Some(clean(&e.message, 120)),
        }
    }

    pub fn clear_ended(&mut self) -> Vec<TicketId> {
        let (ended, open) = std::mem::take(&mut self.rows)
            .into_iter()
            .partition(|r| r.state.is_settled());
        self.rows = open;
        ended.into_iter().map(|r: Row| r.entry.passenger).collect()
    }
}

pub(crate) fn render(
    buf: &mut Buffer,
    body: &mut Lines,
    passengers: &Passengers,
    now_ms: u64,
    th: &Theme,
) {
    if passengers.rows.is_empty() {
        return;
    }
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let ended = passengers
        .rows
        .iter()
        .filter(|r| r.state.is_settled())
        .count();
    body.line(
        buf,
        &format!(
            "  shell passengers  {} registered, {} ended (c clears the ended)",
            passengers.rows.len(),
            ended
        ),
        Style::new().fg(th.fg).add_modifier(Modifier::BOLD),
    );
    let room = usize::from(body.left.height / 3).max(3);
    let shown = passengers.rows.len().min(room);
    let (origin_w, profile_w) = if body.left.width >= 100 {
        (14, 14)
    } else {
        (10, 10)
    };
    let columns = |buf: &mut Buffer, row: Rect, text: [&str; 6], styles: [Style; 6]| {
        let widths = [8, 17, 5, origin_w, profile_w, 0];
        let mut x = 0u16;
        for ((w, t), s) in widths.iter().zip(text).zip(styles) {
            let w = if *w == 0 {
                row.width.saturating_sub(x)
            } else {
                *w
            };
            put(buf, row, x, 0, &clip(t, usize::from(w)), s);
            x = x.saturating_add(w + 1);
        }
    };
    let row = body.next();
    columns(
        buf,
        row,
        ["passenger", "state", "for", "origin", "profile", "command"],
        [dim; 6],
    );
    for r in passengers.rows.iter().take(shown) {
        let row = body.next();
        let mut command = clean(&r.entry.argv.join(" "), 200);
        if let Some(why) = r
            .lost
            .as_ref()
            .map(|l| format!("lost: {l}"))
            .or_else(|| r.reason.clone())
        {
            command = format!("{} ({})", clip(&command, 28), clean(&why, 120));
        }
        let mut styles = [fg; 6];
        styles[1] = Style::new().fg(state_colour(r.state, th));
        columns(
            buf,
            row,
            [
                &short_id(r.entry.passenger),
                r.state.as_str(),
                &ago(now_ms.saturating_sub(r.since_ms)),
                &clean(&r.entry.origin, 64),
                &clean(&r.entry.profile, 64),
                &command,
            ],
            styles,
        );
    }
    if passengers.rows.len() > shown {
        body.line(
            buf,
            &format!("  and {} more", passengers.rows.len() - shown),
            dim,
        );
    }
    body.next();
}

pub(crate) fn follow(
    client: Arc<dyn DepotClient>,
    passenger: TicketId,
    updates: mpsc::Sender<Update>,
) {
    tokio::spawn(async move {
        let mut lost_since: Option<tokio::time::Instant> = None;
        let mut first = true;
        loop {
            let asked = tokio::time::Instant::now();
            let reply = if first {
                client.status(passenger).await
            } else {
                client
                    .wait(passenger, MAX_WAIT_MS)
                    .await
                    .map(|w| w.passenger)
            };
            let settled = match &reply {
                Ok(status) => {
                    first = false;
                    lost_since = None;
                    status.state.is_settled()
                }
                Err(e) => {
                    let since = *lost_since.get_or_insert(asked);
                    e.code != ErrorCode::CoordinatorUnavailable || since.elapsed() >= RECONNECT
                }
            };
            let sent = updates
                .send(Update::Followed(passenger, reply.map(Box::new)))
                .await;
            if settled || sent.is_err() {
                return;
            }
            if asked.elapsed() < MIN_ASK {
                tokio::time::sleep(MIN_ASK).await;
            }
        }
    });
}
