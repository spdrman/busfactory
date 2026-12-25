//! The route drawn in the centre column (#518): what is loaded, where it is scrolled, and the
//! run it follows. The data is `distribution::flow`; `diagram::route` draws it.

use std::cell::Cell;

use busfactory_core::attach::clean;
use busfactory_core::route::matrix::{routing, Matrix};
use busfactory_core::route::{distribution, durable};
use serde_json::Value;

use crate::Ui;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stop {
    pub key: String,
    pub driver: String,
    pub model: String,
    pub status: Option<String>,
    /// The attached session a running stop is on.
    pub session: Option<String>,
    pub since_ms: Option<u64>,
    pub attempts: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    /// The condition, when it is not "the stop before completed".
    pub when: Option<String>,
    /// `max_iterations`: the connection goes back.
    pub times: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub lanes: Vec<Vec<usize>>,
    pub at_once: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlowView {
    pub name: String,
    /// The followed run's state.
    pub state: Option<String>,
    pub stops: Vec<Stop>,
    pub links: Vec<Link>,
    pub groups: Vec<Group>,
    /// The critical path, as stop indexes.
    pub path: Vec<usize>,
    /// The client whose panel this came with; it closes with the panel.
    pub client: Option<String>,
    /// The scheduler run whose journal gives the states.
    pub run: Option<String>,
    /// The run was seen working, so its end closes the view.
    seen_live: bool,
    pub expanded: bool,
    pub timeline: bool,
    pub chart: Option<busfactory_core::route::timeline::Timeline>,
    pub routing: bool,
    pub matrix: Option<Matrix>,
    pub sessions: std::collections::BTreeMap<String, String>,
    /// Pinned (#528): Esc leaves it, the end of its run leaves it, only `/route unpin` closes it.
    pub pinned: bool,
    /// A pinned pane folded to one line (F7).
    pub collapsed: bool,
    /// A pinned pane that has PgUp, PgDn and Ctrl+O (F6).
    pub focused: bool,
    /// The first row shown; `None` follows the first running stop.
    pub scroll: Option<usize>,
    /// (first row, rows, rows that fit) of the last frame, which scrolling stops from.
    pub drawn: Cell<(usize, usize, usize)>,
}

impl FlowView {
    fn parse(flow: &Value) -> Option<Self> {
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        // A client's text is drawn, so it is cut and cleaned here.
        let word = |v: &Value| v.as_str().map(|s| clean(s, 80, false));
        let stops: Vec<Stop> = list(&flow["stops"])
            .iter()
            .take(512)
            .map(|s| Stop {
                key: word(&s["key"]).unwrap_or_default(),
                driver: word(&s["driver"]).unwrap_or_default(),
                model: word(&s["model"]).unwrap_or_default(),
                status: word(&s["status"]),
                session: word(&s["session"]),
                since_ms: s["since_ms"].as_u64(),
                attempts: s["attempts"].as_u64().map_or(0, |n| n.min(9999) as u32),
            })
            .collect();
        let at = |v: &Value| {
            v.as_str()
                .and_then(|k| stops.iter().position(|s| s.key == k))
        };
        let index = |v: &Value| v.as_u64().map(|n| n as usize).filter(|n| *n < stops.len());
        let links = list(&flow["connections"])
            .iter()
            .take(2048)
            .filter_map(|e| {
                Some(Link {
                    from: at(&e["from"])?,
                    to: at(&e["to"])?,
                    when: word(&e["when"]),
                    times: e["times"].as_u64(),
                })
            })
            .collect();
        let mut grouped = std::collections::BTreeSet::new();
        let groups = list(&flow["groups"])
            .iter()
            .filter_map(|g| {
                let lanes: Vec<Vec<usize>> = list(&g["lanes"])
                    .iter()
                    .map(|l| {
                        list(l)
                            .iter()
                            .filter_map(&index)
                            .filter(|i| grouped.insert(*i))
                            .collect::<Vec<_>>()
                    })
                    .filter(|l| !l.is_empty())
                    .collect();
                (!lanes.is_empty()).then(|| Group {
                    lanes,
                    at_once: g["at_once"].as_u64().unwrap_or(1),
                })
            })
            .collect();
        let path = list(&flow["path"]).iter().filter_map(&index).collect();
        (!stops.is_empty()).then(|| Self {
            name: word(&flow["name"]).unwrap_or_default(),
            state: word(&flow["state"]),
            run: word(&flow["journey"]),
            pinned: flow["pin"] == true,
            links,
            groups,
            path,
            stops,
            ..Self::default()
        })
    }

    /// PgUp and PgDn: a screen of rows at a time.
    pub fn page(&mut self, down: bool) {
        let (first, rows, fit) = self.drawn.get();
        let step = fit.max(1);
        let to = if down {
            first + step
        } else {
            first.saturating_sub(step)
        };
        self.scroll = Some(to.min(rows.saturating_sub(step)));
    }
}

impl Ui {
    pub fn journal_of(&self, run: &busfactory_core::tools::LeadlessJourney) -> Option<String> {
        if let Some(journal) = run.journal {
            return Some(journal.to_string());
        }
        let (root, project) = self.journals.as_deref().zip(self.project.as_deref())?;
        durable::live_journey(root, project, &run.route).filter(|_| run.state == "running")
    }

    /// Draws `flow` (`distribution::flow`) in the centre column until Esc.
    pub fn open_flow(&mut self, flow: &Value, client: Option<String>) {
        let Some(view) = FlowView::parse(flow) else {
            return;
        };
        // A pinned pane outlives the panel that came with it.
        let client = client.filter(|_| !view.pinned);
        let mut view = FlowView { client, ..view };
        // A show never replaces a pinned pane: it opens above it, and Esc closes it (#539).
        if !view.pinned && self.flow.as_ref().is_some_and(|f| f.pinned) {
            self.over = Some(view);
            return;
        }
        // A run that is already going is looked for once, here. One that starts later is waited
        // for only when this session started it (`awaited_journey`).
        if view.run.is_none() {
            view.run = self
                .journals
                .as_deref()
                .zip(self.project.as_deref())
                .and_then(|(root, project)| durable::live_journey(root, project, &view.name));
        }
        self.flow = Some(view);
        if let Some(clock) = &mut self.flow_clock {
            clock.reset();
        }
        self.refresh_flow();
    }

    /// Waits until the followed run is to be read again; forever while there is none.
    pub async fn flow_due(&mut self) {
        // A run that was never seen working and is over will not change, nor close the view.
        let followed = self.flow.as_ref().is_some_and(|f| {
            f.run.is_some()
                && (f.seen_live
                    || !matches!(
                        f.state.as_deref(),
                        Some("completed" | "failed" | "cancelled")
                    ))
        });
        if !followed && self.awaited_journey.is_none() {
            return std::future::pending().await;
        }
        self.flow_clock
            .get_or_insert_with(|| {
                let mut clock = tokio::time::interval(std::time::Duration::from_millis(500));
                // Not the ticks missed while nothing was followed, one after another.
                clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                clock
            })
            .tick()
            .await;
    }

    /// Reads the followed run's journal again, or finds the run to follow. When a run that was
    /// seen working ends, the diagram goes and the sentence saying how it ended comes back.
    pub fn refresh_flow(&mut self) -> Option<String> {
        let root = self.journals.clone()?;
        // A run that has not begun after this long is not coming.
        let wait = std::time::Duration::from_secs(600);
        self.awaited_journey
            .take_if(|(_, since)| since.elapsed() > wait);
        if let Some((name, _)) = &self.awaited_journey {
            if let Some((plan, view)) = self
                .project
                .as_deref()
                .and_then(|project| durable::live_journey(&root, project, name))
                .and_then(|id| durable::watch(&root, &id))
            {
                self.awaited_journey = None;
                let mut flow = distribution::flow(&plan, Some(&view));
                flow["journey"] = view["journey_id"].clone();
                // A pinned pane follows the run it was waiting for, as it was left.
                let kept = self.flow.take().filter(|f| f.pinned);
                self.flow = FlowView::parse(&flow).map(|now| match kept {
                    Some(old) => FlowView {
                        pinned: true,
                        collapsed: old.collapsed,
                        focused: old.focused,
                        ..now
                    },
                    None => now,
                });
            }
        }
        let queue = self.attach.queue();
        let status = self.attach.status();
        let pool = status["pool"].clone();
        let reports = self
            .attach
            .stops()
            .iter()
            .map(busfactory_core::attach::Stop::row)
            .collect::<Vec<_>>();
        let old = self.flow.as_mut()?;
        let (plan, mut seen) = durable::watch(&root, old.run.as_deref()?)?;
        if let Some(rows) = seen["stops"].as_array_mut() {
            let queue = queue.as_array().cloned().unwrap_or_default();
            distribution::place_sessions(rows, &plan, queue);
        }
        let live = seen["live"] == true;
        let mut sessions = std::mem::take(&mut old.sessions);
        for row in seen["stops"].as_array().into_iter().flatten() {
            if let (Some(stop), Some(session)) = (row["stop"].as_str(), row["session"].as_str()) {
                sessions.insert(stop.to_owned(), session.to_owned());
            }
        }
        let matrix = old
            .run
            .as_deref()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .and_then(|id| durable::peek(&root, id).ok())
            .map(|peeked| {
                let rows = |v: &Value| v.as_array().cloned().unwrap_or_default();
                routing(
                    &plan,
                    &peeked,
                    &sessions,
                    &rows(&pool),
                    &rows(&queue),
                    &reports,
                )
            });
        let mut now = FlowView::parse(&distribution::flow(&plan, Some(&seen)))?;
        now.run.clone_from(&old.run);
        now.client.clone_from(&old.client);
        now.drawn.clone_from(&old.drawn);
        (now.expanded, now.scroll) = (old.expanded, old.scroll);
        now.timeline = old.timeline;
        now.chart = if old.timeline {
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            busfactory_core::route::timeline::load(&root, old.run.as_deref()?, Some(at)).map(
                |mut chart| {
                    chart.attach_telemetry(&plan, &reports);
                    chart
                },
            )
        } else {
            old.chart.take()
        };
        (now.routing, now.matrix, now.sessions) = (old.routing, matrix, sessions);
        (now.pinned, now.collapsed, now.focused) = (old.pinned, old.collapsed, old.focused);
        now.seen_live = old.seen_live || live;
        let ended = now.seen_live
            && !live
            && matches!(
                now.state.as_deref(),
                Some("completed" | "failed" | "cancelled")
            );
        if ended {
            let said = format!(
                "route {} {}",
                now.name,
                now.state.as_deref().unwrap_or_default()
            );
            // A pinned pane keeps the finished lanes, and stops reading a journal that is over.
            if old.pinned {
                now.seen_live = false;
                *old = now;
            } else {
                self.flow = None;
            }
            return Some(said);
        }
        *old = now;
        None
    }
}
