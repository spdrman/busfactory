//! `reduce(graph, msg) -> writes` (02 section 3, 03 section 6). No IO. The only side effect is
//! on the in-memory side store (sealing a block, pushing a log row), which is the spec's own
//! design: `reduce` is what bumps handle versions.
//!
//! Writes are keyed by `NodeKey`, not `Node`, because a message that creates a shift writes
//! nodes that do not exist yet; `step` registers them just before the commit.

use busfactory_graph::{Graph, NodeKey, Value};
use busfactory_provider::StreamChunk;
use indexmap::IndexMap;
use ulid::Ulid;

use super::store::{Done, Ev, Store, Tool, OUTPUT_KEEP};
use super::value::{as_i64, as_list, as_str, get, list, map, map_of, n, pushed, s, with};
use super::*;
use crate::driver::{DriverDef, Isolation, ModelRef, Role, Scope};
use crate::error::{BusfactoryError, CredentialError};
use crate::ids::{DriverName, PermissionId, ShiftId};
use crate::msg::{
    AccountView, ClientEvent, Command, Decision, ModelTarget, Msg, Pane, Screen, Selection, TrOp,
    UiIntent,
};
use crate::orchestrator::parse_mentions;
use crate::route::{self, RouteRow};
use crate::run::{Progress, ShiftStatus, Usage};

/// What `reduce` may not read from the world itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Env {
    pub now_ms: u64,
    pub ticks_dropped: u64,
}

pub type Writes = Vec<(NodeKey, Value)>;

static NULL: Value = Value::Null;
const ADVICE_KEEP: usize = 8;

/// A shift to put in the queue. Four callers fill different subsets (the lead's first prompt,
/// `AssignDriver`, `Fork` and a `@driver-` mention), so the fields travel together.
struct Queue<'a> {
    driver: &'a str,
    role: Option<Role>,
    prompt: &'a str,
    background: bool,
    isolation: Isolation,
    parent: Option<ShiftId>,
    shift: Option<ShiftId>,
    model: Option<&'a str>,
    account: Option<&'a str>,
    /// Starts from the conversation of `parent`, whose driver it runs.
    fork: bool,
}

impl<'a> Queue<'a> {
    fn new(
        driver: &'a str,
        prompt: &'a str,
        background: bool,
        isolation: Isolation,
        parent: Option<ShiftId>,
    ) -> Self {
        Self {
            driver,
            role: None,
            prompt,
            background,
            isolation,
            parent,
            shift: None,
            model: None,
            account: None,
            fork: false,
        }
    }
}

struct R<'a> {
    g: &'a dyn Graph,
    store: &'a Store,
    env: Env,
    out: IndexMap<NodeKey, Value>,
    /// The client a `Msg::Via` or `Msg::Client` came from: every log row and every shift this
    /// message writes carries `via: "mcp"` and its name.
    via: Option<String>,
}

impl R<'_> {
    fn cur(&self, key: &str) -> &Value {
        self.g.read_key(key).unwrap_or(&NULL)
    }

    /// The pending write for `key`, else the graph's value.
    fn now(&self, key: &str) -> Value {
        self.out
            .get(key)
            .cloned()
            .unwrap_or_else(|| self.cur(key).clone())
    }

    fn put(&mut self, key: impl Into<NodeKey>, v: Value) {
        self.out.insert(key.into(), v);
    }

    fn log(&mut self, level: &str, text: &str) {
        self.log_row(level, "", None, text, Vec::new());
    }

    /// A log row with the columns the session log draws: who said it, which run it belongs to
    /// (a double click opens that run's transcript) and, for a navigator answer, `p` and the verdict.
    fn log_row(
        &mut self,
        level: &str,
        actor: &str,
        shift: Option<String>,
        text: &str,
        extra: Vec<(&str, Value)>,
    ) {
        let mut fields = vec![
            ("at", n(self.env.now_ms)),
            ("level", s(level)),
            ("actor", s(actor)),
            ("shift", shift.map_or(Value::Null, |r| s(&r))),
            ("text", s(text)),
        ];
        fields.extend(extra);
        if let Some(client) = &self.via {
            fields.push(("via", s("mcp")));
            fields.push(("client", s(client)));
        }
        let h = self.store.log_push(map_of(fields));
        self.out.insert(LOG.into(), Value::Handle(h));
        // A log that is not following holds its place while rows arrive below it.
        if matches!(self.now(LOG_FOLLOW), Value::Bool(false)) {
            let key = scroll_key("log");
            let at = as_i64(&self.now(&key)).unwrap_or(0);
            if at > 0 {
                self.put(key, n(at + 1));
            }
        }
    }

    fn status(&self, shift: &str) -> Option<ShiftStatus> {
        as_str(self.cur(&shift_key(shift, "status"))).and_then(ShiftStatus::parse)
    }

    fn set_status(&mut self, shift: impl std::fmt::Display, st: ShiftStatus) {
        self.put(shift_key(shift, "status"), s(&st.as_value()));
    }

    fn shift_exists(&self, shift: &str) -> bool {
        as_list(self.cur(SHIFTS_ORDER))
            .iter()
            .any(|v| as_str(v) == Some(shift))
    }

    fn def(&self, driver: &str) -> Option<Value> {
        as_list(self.cur(DRIVERS_DEFS))
            .iter()
            .find(|d| get(d, "name").and_then(as_str) == Some(driver))
            .cloned()
    }

    /// Creates the nodes of a shift and appends it to the order. Returns the transcript entry.
    fn new_shift(&mut self, id: &str, meta: Value, status: ShiftStatus) {
        let entry = self.store.new_transcript();
        let (blocks, tail) = self.store.handles(entry);
        let order = pushed(&self.now(SHIFTS_ORDER), s(id));
        self.put(SHIFTS_ORDER, order);
        self.put(shift_key(id, "meta"), meta);
        self.put(shift_key(id, "status"), s(&status.as_value()));
        self.put(shift_key(id, "turns"), n(0));
        self.put(shift_key(id, "usage"), zero_usage());
        self.put(shift_key(id, "progress"), Value::Null);
        self.put(shift_key(id, "blocks"), Value::Handle(blocks));
        self.put(shift_key(id, "tail"), Value::Handle(tail));
        self.put(shift_key(id, "error"), Value::Null);
        self.put(shift_key(id, "cancel_requested"), Value::Bool(false));
    }

    /// A deterministic id: the clock for the time part, the session and a counter for the rest.
    fn next_shift_id(&mut self) -> ShiftId {
        // The pending value: two shifts queued in one step (two `@driver-` mentions) get two ids.
        let seq = as_i64(&self.now(SHIFT_SEQ)).unwrap_or(0) + 1;
        self.put(SHIFT_SEQ, n(seq));
        let session = as_str(self.cur(SESSION_ID))
            .and_then(|t| Ulid::from_string(t).ok())
            .map_or(0, |u| u.random());
        let random = ((session & 0xFFFF_FFFF_FFFF) << 16) | (seq as u128 & 0xFFFF);
        ShiftId(Ulid::from_parts(self.env.now_ms, random))
    }

    fn depth_of(&self, parent: Option<ShiftId>) -> i64 {
        parent.map_or(0, |p| {
            get(self.cur(&shift_key(p, "meta")), "depth")
                .and_then(as_i64)
                .map_or(0, |d| d + 1)
        })
    }

    fn queue_shift(&mut self, q: Queue) {
        let max = get(self.cur(LIMITS), "max_shifts_per_session")
            .and_then(as_i64)
            .unwrap_or(500);
        if as_list(&self.now(SHIFTS_ORDER)).len() as i64 >= max {
            self.log("warn", "shift limit reached, nothing queued");
            return;
        }
        // A command that arrives twice queues one shift.
        if q.shift.is_some_and(|id| self.shift_exists(&id.to_string())) {
            return;
        }
        let id = q.shift.unwrap_or_else(|| self.next_shift_id());
        let def = self.def(q.driver);
        let role = q
            .role
            .or_else(|| {
                def.as_ref()
                    .and_then(|d| get(d, "role"))
                    .and_then(as_str)
                    .and_then(Role::parse)
            })
            .unwrap_or(Role::Driver);
        // A definition with `background: true` forces background (01 section 4.3).
        let background = q.background
            || def
                .as_ref()
                .and_then(|d| get(d, "background"))
                .is_some_and(|b| *b == Value::Bool(true));
        let account = q
            .account
            .or_else(|| {
                def.as_ref()
                    .and_then(|d| get(d, "account"))
                    .and_then(as_str)
            })
            .unwrap_or("")
            .to_owned();
        let label: String = q
            .prompt
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(48)
            .collect();
        let meta = map([
            ("driver", s(q.driver)),
            ("role", s(role.as_str())),
            (
                "parent",
                q.parent.map_or(Value::Null, |p| s(&p.to_string())),
            ),
            ("depth", n(self.depth_of(q.parent))),
            // What the caller asked for; `ShiftStarted` replaces it with what the shift got.
            ("model", s(q.model.unwrap_or(""))),
            ("account", s(&account)),
            ("label", s(&label)),
            ("started_at", Value::Null),
            ("background", Value::Bool(background)),
            ("isolation", s(q.isolation.as_str())),
            ("prompt", self.store.inline_or_handle(q.prompt)),
        ]);
        let meta = if q.fork {
            with(&meta, "fork", Value::Bool(true))
        } else {
            meta
        };
        // A shift a client of the control socket started says so on its card and in its meta.
        let meta = match &self.via {
            Some(client) => with(&with(&meta, "via", s("mcp")), "client", s(client)),
            None => meta,
        };
        // A parent that already ended can no longer take the result: the shift is never started.
        let orphan = q.parent.is_some_and(|p| {
            self.status(&p.to_string())
                .is_some_and(ShiftStatus::is_terminal)
        });
        let status = if orphan {
            ShiftStatus::Cancelled
        } else {
            ShiftStatus::Queued
        };
        self.new_shift(&id.to_string(), meta, status);
        self.log("info", &format!("queued {}", q.driver));
    }

    /// Queued shifts below `parent` can no longer start (their parent ended): cancels them, and
    /// the queued shifts below those.
    fn cancel_queued_below(&mut self, parent: &str) {
        let order = as_list(self.cur(SHIFTS_ORDER)).to_vec();
        let mut dead = vec![parent.to_owned()];
        // Children come after their parents in the order, so one pass reaches them all.
        for id in order.iter().filter_map(as_str) {
            let of_dead = get(self.cur(&shift_key(id, "meta")), "parent")
                .and_then(as_str)
                .is_some_and(|p| dead.iter().any(|d| d == p));
            if of_dead && self.status(id) == Some(ShiftStatus::Queued) {
                self.set_status(id, ShiftStatus::Cancelled);
                dead.push(id.to_owned());
            }
        }
    }

    /// The driver name of a shift, for the log's actor column.
    fn driver_of(&self, shift: &str) -> String {
        get(self.cur(&shift_key(shift, "meta")), "driver")
            .and_then(as_str)
            .unwrap_or("")
            .to_owned()
    }

    fn transcript_id(&self, shift: &str) -> Option<u64> {
        match self.now(&shift_key(shift, "blocks")) {
            Value::Handle(h) if h.id != 0 => Some(h.id),
            _ => None,
        }
    }

    /// Writes both handles of the shift's transcript, after the store changed.
    fn bump(&mut self, shift: &str, entry: u64) {
        let (blocks, tail) = self.store.handles(entry);
        self.put(shift_key(shift, "blocks"), Value::Handle(blocks));
        self.put(shift_key(shift, "tail"), Value::Handle(tail));
    }

    /// Puts an event into the shift's transcript.
    fn event(&mut self, shift: &str, ev: Ev) {
        if let Some(entry) = self.transcript_id(shift) {
            self.store.push_event(entry, ev);
            self.bump(shift, entry);
        }
    }

    /// Opens a modal. A transcript starts with a fresh view state; a permission prompt remembers
    /// what it covered.
    fn open_modal(&mut self, name: &str) {
        let cur = self.now(MODAL);
        if name == "permission" && !matches!(cur, Value::Null) && as_str(&cur) != Some("permission")
        {
            self.put(MODAL_UNDER, cur);
        }
        if let Some(shift) = name.strip_prefix("transcript:") {
            self.put(
                TRANSCRIPT_UI,
                map([
                    ("shift", s(shift)),
                    ("follow", Value::Bool(true)),
                    ("top", n(0)),
                    ("sel", Value::Null),
                    ("expanded", list(vec![])),
                    ("at", Value::Null),
                    ("ver", Value::Null),
                    ("evicted", Value::Null),
                ]),
            );
        }
        if matches!(
            name,
            "palette" | "drivers" | "accounts" | "providers" | "routes" | "runs"
        ) || name.starts_with("models:")
        {
            self.put(SCREEN_SEL, n(0));
            self.put(PALETTE_TEXT, s(""));
        }
        self.put(MODAL, s(name));
    }

    /// Closes the modal. A finished shift's transcript goes back out of memory; a prompt that was
    /// covering another modal gives it back.
    fn close_modal(&mut self) {
        let cur = self.now(MODAL);
        if let Some(shift) = as_str(&cur).and_then(|m| m.strip_prefix("transcript:")) {
            if self.status(shift).is_some_and(ShiftStatus::is_terminal) {
                if let Some(entry) = self.transcript_id(shift) {
                    self.store.evict_finished(entry);
                    self.bump(shift, entry);
                }
            }
            self.put(TRANSCRIPT_UI, Value::Null);
        }
        let back = if as_str(&cur) == Some("permission") {
            self.now(MODAL_UNDER)
        } else {
            Value::Null
        };
        if !matches!(self.now(MODAL_UNDER), Value::Null) {
            self.put(MODAL_UNDER, Value::Null);
        }
        self.put(MODAL, back);
    }

    /// A key or click in the open transcript.
    fn transcript_op(&mut self, op: TrOp) {
        let st = self.now(TRANSCRIPT_UI);
        let Some(shift) = get(&st, "shift").and_then(as_str).map(str::to_owned) else {
            return;
        };
        let Some(entry) = self.transcript_id(&shift) else {
            return;
        };
        let size = self.now(SIZE);
        let cols = get(&size, "cols").and_then(as_i64).unwrap_or(80);
        let rows = get(&size, "rows").and_then(as_i64).unwrap_or(24);
        let (width, height) =
            transcript_body(cols.clamp(0, 9999) as u16, rows.clamp(0, 9999) as u16);
        let expanded: Vec<String> = get(&st, "expanded")
            .map(as_list)
            .unwrap_or_default()
            .iter()
            .filter_map(as_str)
            .map(str::to_owned)
            .collect();
        let ver = get(&st, "ver")
            .and_then(as_i64)
            .and_then(|v| u32::try_from(v).ok());
        let total = |r: &Self, expanded: &[String]| {
            r.store
                .transcript_rows(entry, width, expanded, ver, (None, 0))
                .total
        };
        let follow = matches!(get(&st, "follow"), Some(Value::Bool(true)));
        let max_top = |t: usize| t.saturating_sub(height);
        let mut st = st;
        match op {
            TrOp::Scroll(lines) => {
                let t = total(self, &expanded);
                let cur = if follow {
                    max_top(t)
                } else {
                    get(&st, "top").and_then(as_i64).unwrap_or(0).max(0) as usize
                };
                let top = (cur.min(max_top(t)) as i64 - i64::from(lines))
                    .clamp(0, max_top(t) as i64) as usize;
                st = with(&st, "top", n(top));
                st = with(&st, "follow", Value::Bool(top >= max_top(t)));
            }
            TrOp::Top => {
                st = with(&st, "top", n(0));
                st = with(&st, "follow", Value::Bool(total(self, &expanded) <= height));
            }
            TrOp::Bottom => st = with(&st, "follow", Value::Bool(true)),
            TrOp::Tool(sel) => {
                let t = total(self, &expanded);
                let first = if follow {
                    max_top(t)
                } else {
                    get(&st, "top").and_then(as_i64).unwrap_or(0).max(0) as usize
                };
                let seen =
                    self.store
                        .transcript_rows(entry, width, &expanded, ver, (Some(first), height));
                let visible: Vec<i64> = seen
                    .rows
                    .iter()
                    .filter_map(|r| match r {
                        super::store::Row::Tool { ordinal, .. } => Some(*ordinal as i64),
                        _ => None,
                    })
                    .collect();
                let cur = get(&st, "sel").and_then(as_i64);
                let next = match sel {
                    Selection::Index(i) => Some(i),
                    Selection::Clear => None,
                    Selection::Next => cur
                        .and_then(|c| visible.iter().copied().find(|v| *v > c))
                        .or_else(|| visible.first().copied()),
                    Selection::Prev => cur
                        .and_then(|c| visible.iter().copied().rev().find(|v| *v < c))
                        .or_else(|| visible.last().copied()),
                };
                st = with(&st, "sel", next.map_or(Value::Null, n));
            }
            TrOp::Toggle => {
                let call = get(&st, "sel")
                    .and_then(as_i64)
                    .and_then(|o| usize::try_from(o).ok())
                    .and_then(|o| self.store.tool_call(entry, o));
                if let Some(call) = call {
                    let mut now = expanded.clone();
                    if let Some(i) = now.iter().position(|c| *c == call) {
                        now.remove(i);
                    } else {
                        now.push(call);
                    }
                    st = with(&st, "expanded", list(now.iter().map(|c| s(c)).collect()));
                }
            }
            TrOp::Back | TrOp::Forward | TrOp::Live => st = self.travel(st, &shift, op),
        }
        self.put(TRANSCRIPT_UI, st);
    }

    /// Steps the transcript view through graph time (03 section 6): to the previous or the next
    /// commit that changed the shift's transcript, or back to now. Past the retained window the
    /// view says so and stays where it was.
    fn travel(&self, st: Value, shift: &str, op: TrOp) -> Value {
        let live = with(
            &with(&with(&st, "at", Value::Null), "ver", Value::Null),
            "evicted",
            Value::Null,
        );
        let Some(node) = self.g.node(&shift_key(shift, "tail")) else {
            return st;
        };
        if op == TrOp::Live {
            return live;
        }
        let log = self.g.commit_log();
        let changes: Vec<u64> = log
            .iter()
            .filter(|c| c.changed_nodes.contains(&node))
            .map(|c| c.time)
            .collect();
        let shown = get(&st, "at")
            .and_then(as_i64)
            .map_or_else(|| changes.last().copied(), |t| Some(t as u64));
        let target = match (op, shown) {
            (TrOp::Back, Some(shown)) => changes.iter().rev().find(|t| **t < shown).copied(),
            (TrOp::Back, None) => None,
            (_, Some(shown)) => changes.iter().find(|t| **t > shown).copied(),
            (_, None) => return st,
        };
        let Some(target) = target else {
            if op == TrOp::Back {
                // Nothing earlier is retained: say where the window starts if history was cut.
                if let busfactory_graph::RetentionResult::Evicted { oldest_retained } =
                    self.g.snapshot_at(1)
                {
                    return with(&st, "evicted", n(oldest_retained));
                }
            }
            return st;
        };
        if changes.last() == Some(&target) {
            return live;
        }
        match self.g.read_at(node, target) {
            busfactory_graph::RetentionResult::Found(Value::Handle(h)) => {
                let st = with(&st, "at", n(target));
                let st = with(&st, "ver", n(h.version));
                with(&st, "evicted", Value::Null)
            }
            busfactory_graph::RetentionResult::Evicted { oldest_retained } => {
                with(&st, "evicted", n(oldest_retained))
            }
            _ => st,
        }
    }

    fn add_usage(&self, base: &Value, delta: &Usage) -> Value {
        let g = |k: &str| get(base, k).and_then(as_i64).unwrap_or(0);
        let cost = match get(base, "cost_usd") {
            Some(Value::F64(c)) => *c,
            _ => 0.0,
        };
        usage_value(
            g("input_tokens") + delta.input_tokens as i64,
            g("output_tokens") + delta.output_tokens as i64,
            g("cache_read") + delta.cache_read as i64,
            g("cache_write") + delta.cache_write as i64,
            cost + delta.cost_usd,
        )
    }

    fn decide(&mut self, id: PermissionId, decision: Decision) {
        let open = as_list(self.cur(PERMISSIONS_OPEN)).to_vec();
        let key = id.to_string();
        let Some(req) = open
            .iter()
            .find(|r| get(r, "id").and_then(as_str) == Some(&key))
            .cloned()
        else {
            return;
        };
        let rest: Vec<Value> = open
            .into_iter()
            .filter(|r| get(r, "id").and_then(as_str) != Some(&key))
            .collect();
        if rest.is_empty() && as_str(&self.now(MODAL)) == Some("permission") {
            self.close_modal();
        }
        self.put(PERMISSIONS_OPEN, list(rest));
        let shift = get(&req, "shift").and_then(as_str).unwrap_or("").to_owned();
        if self.status(&shift) == Some(ShiftStatus::WaitingPermission(id)) {
            self.set_status(&shift, ShiftStatus::Running);
        }
        let call = get(&req, "call").and_then(as_str).unwrap_or("").to_owned();
        let pending = as_list(&self.now(TOOLS_PENDING)).to_vec();
        let next: Vec<Value> = pending
            .into_iter()
            .filter_map(|p| {
                if get(&p, "id").and_then(as_str) != Some(&call) {
                    Some(p)
                } else if decision == Decision::Deny {
                    None
                } else {
                    Some(with(&p, "approved", Value::Bool(true)))
                }
            })
            .collect();
        self.put(TOOLS_PENDING, list(next));
    }

    fn scroll(&mut self, pane: Pane, lines: i32, sideways: bool) {
        let key = scroll_key(&if sideways {
            format!("{}:x", pane.as_str())
        } else {
            pane.as_str().to_owned()
        });
        let mut next = (as_i64(self.cur(&key)).unwrap_or(0) + i64::from(lines)).max(0);
        // The log cannot be scrolled past its oldest row.
        if pane == Pane::Log && !sideways {
            next = next.min(self.store.log_len().saturating_sub(1) as i64);
        }
        // When there are more cards than the three in the window, the row pans between the first
        // card and the one that puts the last card at the window's edge, and no further.
        let cards = self.visible_drivers().len();
        if pane == Pane::Cards && sideways && cards > 3 {
            next = next.min((cards - 3) as i64);
        }
        self.put(key, n(next));
    }

    fn select(&mut self, pane: Pane, sel: Selection) {
        let (key, clear) = match pane {
            Pane::Cards => (SELECTED_CARD, n(0)),
            Pane::Log => (SELECTED_LOG, Value::Null),
            _ => return,
        };
        let cur = as_i64(self.cur(key)).unwrap_or(0);
        let v = match sel {
            Selection::Index(i) => n(i.max(0)),
            Selection::Next => n(cur + 1),
            Selection::Prev => n((cur - 1).max(0)),
            Selection::Clear => clear,
        };
        // The card row shows three at a time: move the window so the selection stays in it.
        if let (Pane::Cards, Some(i)) = (pane, as_i64(&v)) {
            let x_key = scroll_key("cards:x");
            let x = as_i64(self.cur(&x_key)).unwrap_or(0);
            if i < x {
                self.put(x_key, n(i));
            } else if i >= x + 3 {
                self.put(x_key, n(i - 2));
            }
        }
        self.put(key, v);
    }

    /// The drivers that have a card, in the order the cards view lists them (05 section 2.6): not
    /// one dismissed with `x`, and not a finished one that a later shift of the same driver replaced.
    /// `busfactory-tui`'s `view:cards` applies the same two rules.
    fn visible_drivers(&self) -> Vec<String> {
        let all: Vec<&str> = as_list(self.cur(SHIFTS_ORDER))
            .iter()
            .filter_map(as_str)
            .filter(|id| {
                get(self.cur(&shift_key(id, "meta")), "role").and_then(as_str) == Some("driver")
            })
            .collect();
        let driver = |id: &str| get(self.cur(&shift_key(id, "meta")), "driver").and_then(as_str);
        all.iter()
            .enumerate()
            .filter(|(i, id)| {
                let meta = self.cur(&shift_key(id, "meta"));
                let dismissed = matches!(get(meta, "dismissed"), Some(Value::Bool(true)));
                let finished = self.status(id).is_some_and(ShiftStatus::is_terminal);
                let replaced = all[i + 1..].iter().any(|later| driver(later) == driver(id));
                !(dismissed || (finished && replaced))
            })
            .map(|(_, id)| (*id).to_owned())
            .collect()
    }

    /// The shift id of the `index`th card.
    fn card_shift(&self, index: usize) -> Option<String> {
        self.visible_drivers().into_iter().nth(index)
    }

    fn ui(&mut self, i: UiIntent) {
        const ORDER: [Pane; 4] = [Pane::Input, Pane::Cards, Pane::Log, Pane::Instructor];
        match i {
            UiIntent::Focus(p) => self.put(FOCUS, s(p.as_str())),
            UiIntent::FocusNext | UiIntent::FocusPrev => {
                let cur = as_str(&self.now(FOCUS))
                    .and_then(|f| ORDER.iter().position(|p| p.as_str() == f))
                    .unwrap_or(0);
                let next = if i == UiIntent::FocusNext {
                    (cur + 1) % ORDER.len()
                } else {
                    (cur + ORDER.len() - 1) % ORDER.len()
                };
                self.put(FOCUS, s(ORDER[next].as_str()));
            }
            UiIntent::Select(pane, sel) => self.select(pane, sel),
            UiIntent::Scroll {
                pane,
                lines,
                sideways,
            } => {
                self.scroll(pane, lines, sideways);
                if pane == Pane::Log && !sideways {
                    let held = as_i64(&self.now(&scroll_key("log"))).unwrap_or(0);
                    self.put(LOG_FOLLOW, Value::Bool(held == 0));
                }
            }
            UiIntent::ToggleFollow => {
                let on = !matches!(self.now(LOG_FOLLOW), Value::Bool(true));
                self.put(LOG_FOLLOW, Value::Bool(on));
                if on {
                    self.put(scroll_key("log"), n(0));
                }
            }
            UiIntent::OpenMenu { shift, col, row } => self.put(
                MENU,
                map([
                    ("shift", s(&shift.to_string())),
                    ("col", n(col)),
                    ("row", n(row)),
                    ("selected", n(0)),
                ]),
            ),
            UiIntent::CloseMenu => self.put(MENU, Value::Null),
            UiIntent::MenuSelect(i) => {
                let menu = self.now(MENU);
                if !matches!(menu, Value::Null) {
                    self.put(MENU, with(&menu, "selected", n(i.max(0))));
                }
            }
            UiIntent::Mem(mib) => self.put(MEM, n(mib)),
            UiIntent::Open(Pane::Cards) => {
                let index = as_i64(self.cur(SELECTED_CARD)).unwrap_or(0).max(0) as usize;
                if let Some(id) = self.card_shift(index) {
                    self.open_modal(&format!("transcript:{id}"));
                }
            }
            UiIntent::Open(Pane::Instructor) => self.open_modal("advice"),
            UiIntent::Transcript(op) => self.transcript_op(op),
            UiIntent::Loaded(shift) => {
                let id = shift.to_string();
                if let Some(entry) = self.transcript_id(&id) {
                    self.bump(&id, entry);
                }
            }
            UiIntent::Pick(sel) => {
                let cur = as_i64(&self.now(SCREEN_SEL)).unwrap_or(0);
                let next = match sel {
                    Selection::Index(i) => i.max(0),
                    Selection::Next => cur + 1,
                    Selection::Prev => (cur - 1).max(0),
                    Selection::Clear => 0,
                };
                self.put(SCREEN_SEL, n(next));
            }
            UiIntent::ShowPermission => {
                if !as_list(&self.now(PERMISSIONS_OPEN)).is_empty() {
                    self.open_modal("permission");
                }
            }
            UiIntent::Open(_) => {}
            UiIntent::ToggleRail => {
                let open = matches!(self.cur(RAIL_EXPANDED), Value::Bool(true));
                self.put(RAIL_EXPANDED, Value::Bool(!open));
            }
            UiIntent::SetRailWidth(w) => {
                let l = with(self.cur(LAYOUT), "rail", n(w.clamp(22, 80)));
                self.put(LAYOUT, l);
            }
            UiIntent::SetLogRows(h) => {
                let l = with(self.cur(LAYOUT), "log", n(h.clamp(5, 80)));
                self.put(LAYOUT, l);
            }
        }
    }

    fn command(&mut self, c: &Command) {
        match c {
            Command::AssignDriver {
                driver,
                prompt,
                background,
                isolation,
                parent,
                shift,
                model,
                account,
            } => self.queue_shift(Queue {
                shift: *shift,
                model: model.as_deref(),
                account: account.as_ref().map(|a| a.0.as_str()),
                ..Queue::new(driver.as_str(), prompt, *background, *isolation, *parent)
            }),
            Command::Background { shift } => {
                let key = shift_key(shift, "meta");
                if self.shift_exists(&shift.to_string()) {
                    let meta = with(self.cur(&key), "background", Value::Bool(true));
                    self.put(key, meta);
                    self.log("info", "moved to the background");
                }
            }
            Command::Fork {
                prompt,
                parent,
                shift,
            } => {
                // The user's `/fork` has no parent of its own: it forks the lead.
                let parent = parent.or_else(|| {
                    as_list(self.cur(SHIFTS_ORDER))
                        .first()
                        .and_then(as_str)
                        .and_then(|id| id.parse().ok())
                });
                let meta = parent.map(|p| self.cur(&shift_key(p, "meta")).clone());
                let driver = meta
                    .as_ref()
                    .and_then(|m| get(m, "driver"))
                    .and_then(as_str);
                match (parent, driver) {
                    (Some(parent), Some(driver)) => {
                        let role = get(meta.as_ref().unwrap_or(&NULL), "role")
                            .and_then(as_str)
                            .and_then(Role::parse);
                        let driver = driver.to_owned();
                        self.queue_shift(Queue {
                            role,
                            shift: *shift,
                            fork: true,
                            ..Queue::new(&driver, prompt, true, Isolation::None, Some(parent))
                        })
                    }
                    _ => self.log("warn", "nothing to fork"),
                }
            }
            Command::Cancel { shift }
                if self
                    .status(&shift.to_string())
                    .is_some_and(ShiftStatus::is_terminal) =>
            {
                // `x` on a finished shift dismisses its card; the selection stays on a card.
                let key = shift_key(shift, "meta");
                self.put(
                    key.clone(),
                    with(self.cur(&key), "dismissed", Value::Bool(true)),
                );
                let left = self.visible_drivers().len().saturating_sub(1);
                let sel = as_i64(self.cur(SELECTED_CARD)).unwrap_or(0).max(0);
                self.put(SELECTED_CARD, n(sel.min(left.saturating_sub(1) as i64)));
            }
            Command::Cancel { shift } => {
                self.put(shift_key(shift, "cancel_requested"), Value::Bool(true));
                if self.status(&shift.to_string()) == Some(ShiftStatus::Queued) {
                    self.set_status(shift, ShiftStatus::Cancelled);
                    self.cancel_queued_below(&shift.to_string());
                }
            }
            Command::Resume {
                shift,
                message,
                parent,
            } => {
                let id = shift.to_string();
                if !self.status(&id).is_some_and(ShiftStatus::is_terminal) {
                    self.log("warn", "only a finished shift can be resumed");
                    return;
                }
                let key = shift_key(shift, "meta");
                let meta = with(
                    self.cur(&key),
                    "parent",
                    parent.map_or(Value::Null, |p| s(&p.to_string())),
                );
                let meta = with(&meta, "prompt", self.store.inline_or_handle(message));
                self.put(key, with(&meta, "resume", Value::Bool(true)));
                self.set_status(shift, ShiftStatus::Queued);
                self.put(shift_key(shift, "error"), Value::Null);
                self.put(shift_key(shift, "cancel_requested"), Value::Bool(false));
            }
            Command::Retry { shift } => {
                self.set_status(shift, ShiftStatus::Queued);
                self.put(shift_key(shift, "error"), Value::Null);
                self.put(shift_key(shift, "cancel_requested"), Value::Bool(false));
            }
            Command::Permission { id, decision } => self.decide(*id, *decision),
            Command::Focus(p) => self.put(FOCUS, s(p.as_str())),
            Command::Scroll(p, d) => self.scroll(*p, *d, false),
            Command::Select(pane, sel) => self.select(*pane, *sel),
            Command::OpenTranscript(shift) => self.open_modal(&format!("transcript:{shift}")),
            Command::CloseModal => self.close_modal(),
            Command::OpenPalette => self.open_modal("palette"),
            Command::PaletteText(text) => {
                self.put(PALETTE_TEXT, s(text));
                self.put(SCREEN_SEL, n(0));
            }
            Command::OpenScreen(Screen::Drivers) => self.open_modal("drivers"),
            Command::OpenScreen(Screen::Accounts) => self.open_modal("accounts"),
            Command::OpenScreen(Screen::Providers) => self.open_modal("providers"),
            Command::OpenScreen(Screen::ConfirmLogout(account)) => {
                self.open_modal(&format!("confirm:logout:{account}"))
            }
            Command::OpenScreen(Screen::Models(target)) => {
                self.open_modal(&format!("models:{}", target.label()))
            }
            Command::OpenScreen(Screen::ConfirmClear) => self.open_modal("confirm:clear"),
            Command::OpenScreen(Screen::ConfirmCancel(shift)) => {
                self.open_modal(&format!("confirm:cancel:{shift}"))
            }
            Command::OpenScreen(Screen::ShiftStatus(shift)) => {
                self.open_modal(&format!("status:{shift}"))
            }
            Command::OpenScreen(Screen::InstructorStatus) => self.open_modal("status:instructor"),
            Command::OpenScreen(Screen::NavigatorStatus) => self.open_modal("status:navigator"),
            Command::OpenScreen(Screen::Cost) => self.open_modal("cost"),
            Command::OpenScreen(Screen::Routes) => self.open_modal("routes"),
            Command::OpenScreen(Screen::RouteShow) => self.open_modal("route_show"),
            Command::OpenScreen(Screen::Runs) => self.open_modal("runs"),
            Command::OpenScreen(Screen::Depot) => self.open_modal("depot"),
            Command::OpenScreen(Screen::Telemetry) => self.open_modal("telemetry"),
            Command::OpenHelp => self.open_modal("help"),
            Command::LogbookUpdate { section, text } => {
                if ["goal", "now", "in_progress"].contains(&section.as_str()) {
                    let v = self.store.inline_or_handle(text);
                    let l = with(self.cur(LOGBOOK), section, v);
                    self.put(LOGBOOK, l);
                } else {
                    self.log("warn", "unknown logbook section");
                }
            }
            Command::Compact { shift } => self.set_status(shift, ShiftStatus::Compacting),
            Command::SetModel { target, model } => {
                let model = model.trim();
                if model.is_empty() {
                    self.log("warn", "model: needs a model");
                } else if model == "off"
                    && matches!(target, ModelTarget::Lead | ModelTarget::Run(_))
                {
                    let who = if *target == ModelTarget::Lead {
                        "the lead".to_owned()
                    } else {
                        target.label()
                    };
                    self.log("warn", &format!("model: {who} cannot be turned off"));
                } else {
                    // The reducer has no accounts to resolve an alias with: the request waits in
                    // the graph for the executor, which answers with `Msg::ModelSwitched`.
                    let id = as_i64(&self.now(MSG_SEQ)).unwrap_or(0);
                    let req = map([
                        ("id", n(id)),
                        ("target", s(&target.label())),
                        ("model", s(model)),
                    ]);
                    let assist = self.now(SESSION_ASSIST);
                    let queue = pushed(get(&assist, "pending").unwrap_or(&NULL), req);
                    self.put(SESSION_ASSIST, with(&assist, "pending", queue));
                }
            }
            Command::LogFilter(text) => {
                self.put(LOG_FILTER, s(text));
                self.put(scroll_key("log"), n(0));
            }
            Command::Clear => {
                let h = self.store.log_clear();
                self.put(LOG, Value::Handle(h));
            }
            Command::Quit { force } => {
                // A session that got something done asks how it went first (Q11); the answer
                // comes back as a second quit with the modal already open.
                let worked = as_list(self.cur(SHIFTS_ORDER))
                    .iter()
                    .filter_map(as_str)
                    .any(|id| self.status(id) == Some(ShiftStatus::Completed));
                if !*force && worked && as_str(&self.now(MODAL)) != Some("outcome") {
                    self.open_modal("outcome");
                } else {
                    let why = if *force { "forced" } else { "user_quit" };
                    self.put(SHUTDOWN, s(why));
                }
            }
            // Delivery to a shift's mailbox, routes and transfers are effects that land with
            // the orchestrator; the model only records that they were asked for.
            Command::SendMessage { shift, text } => {
                self.event(&shift.to_string(), Ev::User(text.clone()));
                self.log("info", "queued request");
            }
            Command::Route { .. } | Command::CreateTransfer { .. } => {
                self.log("info", "queued request");
            }
            // The loop reads the files and answers with `Msg::RoutesLoaded`.
            Command::RouteFile(_)
            | Command::RouteAuthor { .. }
            | Command::Runs(_)
            | Command::Sessions(_) => {}
        }
    }
}

/// The one line a collapsed tool call shows: the command, the path, the pattern.
pub fn tool_summary(name: &str, input: &serde_json::Value) -> String {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
    };
    let line = match name {
        "bash" => pick(&["command"]),
        _ => pick(&[
            "path",
            "file_path",
            "pattern",
            "query",
            "url",
            "command",
            "prompt",
            "driver",
        ]),
    }
    .map_or_else(|| input.to_string(), str::to_owned);
    line.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

/// `/model <ref>`, `/instructor <ref>` and `/navigator <ref>` as text: a line that reaches the reducer
/// as a prompt (a headless caller, an old recording) still switches the model and never goes to
/// the lead as words.
fn slash_model(text: &str) -> Option<Command> {
    let (word, rest) = text.trim().split_once(char::is_whitespace)?;
    let target = match word {
        "/model" => ModelTarget::Lead,
        "/instructor" => ModelTarget::Instructor,
        "/navigator" => ModelTarget::Navigator,
        _ => return None,
    };
    let model = rest.trim();
    (!model.is_empty()).then(|| Command::SetModel {
        target,
        model: model.to_owned(),
    })
}

/// `/compact` and `/fork <task>` typed while a lead runs: the command, aimed at the lead.
fn slash(text: &str, lead: Option<&str>) -> Option<Command> {
    let lead: ShiftId = lead?.parse().ok()?;
    let (word, rest) = text
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((text.trim(), ""));
    match word {
        "/compact" => Some(Command::Compact { shift: lead }),
        "/fork" if !rest.trim().is_empty() => Some(Command::Fork {
            prompt: rest.trim().to_owned(),
            parent: Some(lead),
            shift: None,
        }),
        _ => None,
    }
}

pub fn usage_value(i: i64, o: i64, cr: i64, cw: i64, cost: f64) -> Value {
    map([
        ("input_tokens", n(i)),
        ("output_tokens", n(o)),
        ("cache_read", n(cr)),
        ("cache_write", n(cw)),
        ("cost_usd", Value::F64(cost)),
    ])
}

fn usage_abs(u: &Usage) -> Value {
    usage_value(
        u.input_tokens as i64,
        u.output_tokens as i64,
        u.cache_read as i64,
        u.cache_write as i64,
        u.cost_usd,
    )
}

fn def_summary(store: &Store, d: &DriverDef) -> Value {
    map([
        ("name", s(d.name.as_str())),
        ("description", s(&d.description)),
        ("role", s(d.role.as_str())),
        (
            "account",
            d.account.as_ref().map_or(Value::Null, |a| s(&a.0)),
        ),
        ("background", Value::Bool(d.background)),
        ("isolation", s(d.isolation.as_str())),
        ("max_turns", d.max_turns.map_or(Value::Null, n)),
        // What the drivers screen lists: where the definition lives, its model and its tools.
        (
            "scope",
            s(match &d.source.scope {
                Scope::Cli => "cli",
                Scope::Project => "project",
                Scope::User => "user",
                Scope::Extra(_) => "extra",
                Scope::Builtin => "builtin",
            }),
        ),
        (
            "path",
            d.source
                .path
                .as_ref()
                .map_or(Value::Null, |p| s(&p.to_string_lossy())),
        ),
        (
            "model",
            s(&match &d.model {
                ModelRef::Alias(a) => a.to_string(),
                ModelRef::Full(m) => m.0.to_string(),
                ModelRef::Inherit => "inherit".to_owned(),
            }),
        ),
        (
            "tools",
            s(&match &d.tools.allow {
                None => "all".to_owned(),
                Some(allow) => allow
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            }),
        ),
        // Prompt bodies never enter the graph.
        ("prompt", Value::Handle(store.put_text(&d.system_prompt))),
    ])
}

fn account_value(a: &AccountView) -> Result<Value, BusfactoryError> {
    let ok = a.key_ref == "none"
        || ["keyring:", "env:", "file:"]
            .iter()
            .any(|p| a.key_ref.starts_with(p));
    if !ok {
        return Err(CredentialError::NotAReference(a.name.clone()).into());
    }
    let mut v = map([
        ("name", s(&a.name.0)),
        ("provider", s(&a.provider)),
        ("label", s(&a.label)),
        (
            "default_model",
            a.default_model.as_ref().map_or(Value::Null, |m| s(&m.0)),
        ),
        ("key_ref", s(&a.key_ref)),
    ]);
    // Only an account that lists models carries the key, so a graph without them keeps its shape.
    if !a.models.is_empty() {
        let price = |p: Option<f64>| p.map_or(Value::Null, Value::F64);
        let rows = a.models.iter().map(|m| {
            map([
                ("id", s(&m.id.0)),
                ("alias", m.alias.as_deref().map_or(Value::Null, s)),
                ("context", n(m.context_window)),
                ("input", price(m.input_per_mtok)),
                ("output", price(m.output_per_mtok)),
                ("tools", Value::Bool(m.tools)),
                ("thinking", Value::Bool(m.thinking)),
                ("images", Value::Bool(m.images)),
                ("cache", Value::Bool(m.cache)),
                ("logprobs", Value::Bool(m.logprobs)),
            ])
        });
        v = with(&v, "models", list(rows.collect()));
    }
    Ok(v)
}

/// The writes for one message. Always includes `model:last_msg` and `eng:msg_seq`, so every
/// message changes the graph and therefore produces exactly one commit.
pub fn reduce(
    g: &dyn Graph,
    store: &Store,
    msg: &Msg,
    env: Env,
) -> Result<Writes, BusfactoryError> {
    let mut r = R {
        g,
        store,
        env,
        out: IndexMap::new(),
        via: None,
    };
    arm(&mut r, msg)?;

    let seq = as_i64(r.cur(MSG_SEQ)).unwrap_or(0) + 1;
    r.put(MSG_SEQ, n(seq));
    r.put(LAST_MSG, with(&msg.summary(), "seq", n(seq)));
    let clock = (env.now_ms / 1000 * 1000) as i64;
    if as_i64(r.cur(CLOCK_MS)) != Some(clock) {
        r.put(CLOCK_MS, n(clock));
    }
    // The first message starts the 30 s clock; without this a fresh session would look as if
    // it had not been saved since 1970.
    if as_i64(r.cur(SNAPSHOT_MS)) == Some(0) && env.now_ms > 0 {
        r.put(SNAPSHOT_MS, n(env.now_ms));
    }
    if matches!(msg, Msg::Persisted) {
        r.put(SNAPSHOT_SEQ, n(seq));
        r.put(SNAPSHOT_MS, n(env.now_ms));
    }
    Ok(r.out.into_iter().collect())
}

fn arm(r: &mut R, msg: &Msg) -> Result<(), BusfactoryError> {
    match msg {
        Msg::Key(_) | Msg::Mouse(_) | Msg::Persisted => {}
        Msg::Ui(i) => r.ui(*i),
        Msg::Resize { cols, rows } => r.put(SIZE, map([("cols", n(*cols)), ("rows", n(*rows))])),
        Msg::Tick => {
            let t = as_i64(r.cur(TICK)).unwrap_or(0) + 1;
            r.put(TICK, n(t));
            r.put(TICKS_DROPPED, n(r.env.ticks_dropped));
        }
        Msg::SubmitPrompt { text } => {
            if let Some(c) = slash_model(text) {
                r.command(&c);
            } else if as_list(r.cur(SHIFTS_ORDER)).is_empty() {
                r.queue_shift(Queue {
                    role: Some(Role::Lead),
                    ..Queue::new("lead", text, false, Isolation::None, None)
                });
            } else if let Some(c) =
                slash(text, as_list(r.cur(SHIFTS_ORDER)).first().and_then(as_str))
            {
                r.command(&c);
            } else if !parse_mentions(text).is_empty() {
                // `@driver-<name> <rest>` is a forced delegate, one for each driver the prompt
                // mentions; the lead still gets the results.
                let lead = as_list(r.cur(SHIFTS_ORDER))
                    .first()
                    .and_then(as_str)
                    .and_then(|id| id.parse().ok());
                for (driver, rest) in parse_mentions(text) {
                    r.queue_shift(Queue::new(
                        driver.as_str(),
                        rest,
                        true,
                        Isolation::None,
                        lead,
                    ));
                }
            } else {
                r.log("info", "prompt for the running lead");
                // A client's message shows in the lead's transcript with its badge (#274).
                if let (Some(client), Some(lead)) = (
                    r.via.clone(),
                    as_list(r.cur(SHIFTS_ORDER))
                        .first()
                        .and_then(as_str)
                        .map(str::to_owned),
                ) {
                    r.event(&lead, Ev::User(format!("[mcp {client}] {text}")));
                }
            }
        }
        Msg::Command(c) => r.command(c),
        Msg::Via { client, msg } => {
            r.via = Some(client.clone());
            let what = match msg.inner() {
                Msg::SubmitPrompt { .. } => "sent a prompt".to_owned(),
                Msg::Command(Command::Permission { .. }) => {
                    "answered a permission prompt".to_owned()
                }
                Msg::Command(Command::Cancel { .. }) => "cancelled a shift".to_owned(),
                Msg::Command(c) => format!("ran {}", crate::msg::command_name(c)),
                other => format!("sent {}", other.name()),
            };
            r.log_row("info", "mcp", None, &format!("{client} {what}"), Vec::new());
            arm(r, msg)?;
        }
        Msg::Client { name, event } => {
            r.via = Some(name.clone());
            let (level, text) = match event {
                ClientEvent::Connected => ("info", format!("{name} connected")),
                ClientEvent::Disconnected => ("info", format!("{name} disconnected")),
                ClientEvent::Refused(why) => ("warn", format!("{name}: refused {why}")),
                ClientEvent::Note(what) => ("info", format!("{name}: {what}")),
            };
            r.log_row(level, "mcp", None, &text, Vec::new());
        }
        Msg::ShiftStarted {
            shift,
            driver,
            role,
            parent,
            model,
            account,
        } => {
            let id = shift.to_string();
            let old = r.cur(&shift_key(&id, "meta")).clone();
            let had = r.shift_exists(&id);
            let base = |k: &str, d: Value| get(&old, k).cloned().unwrap_or(d);
            let meta = map([
                ("driver", s(driver.as_str())),
                ("role", s(role.as_str())),
                ("parent", parent.map_or(Value::Null, |p| s(&p.to_string()))),
                (
                    "depth",
                    if had {
                        base("depth", n(0))
                    } else {
                        n(r.depth_of(*parent))
                    },
                ),
                ("model", s(&model.0)),
                ("account", s(&account.0)),
                ("label", base("label", s(driver.as_str()))),
                ("started_at", n(r.env.now_ms)),
                ("background", base("background", Value::Bool(false))),
                ("isolation", base("isolation", s("none"))),
                ("prompt", base("prompt", s(""))),
            ]);
            // Only a fork carries the mark, and a resume's is spent once the shift starts.
            let meta = match get(&old, "fork") {
                Some(f) => with(&meta, "fork", f.clone()),
                None => meta,
            };
            // A shift a client started keeps saying so.
            let meta = match (get(&old, "via"), get(&old, "client")) {
                (Some(via), Some(client)) => {
                    with(&with(&meta, "via", via.clone()), "client", client.clone())
                }
                _ => meta,
            };
            if had {
                r.put(shift_key(&id, "meta"), meta);
                r.set_status(&id, ShiftStatus::Starting);
            } else {
                r.new_shift(&id, meta, ShiftStatus::Starting);
            }
            r.log_row(
                "info",
                driver.as_str(),
                Some(id.clone()),
                "started",
                Vec::new(),
            );
            let prompt = match get(r.cur(&shift_key(&id, "meta")), "prompt")
                .cloned()
                .or_else(|| get(&old, "prompt").cloned())
            {
                Some(Value::Handle(h)) => {
                    r.store.text(&h).map(|t| t.to_string()).unwrap_or_default()
                }
                Some(v) => as_str(&v).unwrap_or("").to_owned(),
                None => String::new(),
            };
            if !prompt.is_empty() {
                // A task a client of `busfactory mcp` gave wears its badge on screen too (#274).
                let prompt = match get(&old, "client").and_then(as_str) {
                    Some(client) => format!("[mcp {client}] {prompt}"),
                    None => prompt,
                };
                r.event(&id, Ev::User(prompt));
            }
        }
        Msg::Stream { shift, chunks } => {
            let id = shift.to_string();
            let Some(entry) = r.transcript_id(&id) else {
                return Ok(());
            };
            let mut text = String::new();
            let mut usage: Option<Value> = None;
            let mut waiting: Option<&str> = None;
            for c in chunks {
                match c {
                    StreamChunk::TextDelta(t) => text.push_str(t),
                    StreamChunk::Waiting(t) => waiting = Some(t),
                    StreamChunk::Usage(u) => {
                        let base = usage
                            .clone()
                            .unwrap_or_else(|| r.cur(&shift_key(&id, "usage")).clone());
                        usage = Some(r.add_usage(&base, u));
                    }
                    _ => {}
                }
            }
            if !text.is_empty() {
                let sealed = r.store.append(entry, &text);
                let (blocks, tail) = r.store.handles(entry);
                r.put(shift_key(&id, "tail"), Value::Handle(tail));
                if sealed {
                    r.put(shift_key(&id, "blocks"), Value::Handle(blocks));
                }
            }
            if let Some(u) = usage {
                r.put(shift_key(&id, "usage"), u);
            }
            // The card shows `waiting for <account> slot` while the rate limit holds it back.
            if let Some(w) = waiting {
                let note = if w.is_empty() { Value::Null } else { s(w) };
                let meta = with(r.cur(&shift_key(&id, "meta")), "waiting", note);
                r.put(shift_key(&id, "meta"), meta);
            }
            let started = chunks.iter().any(|c| !matches!(c, StreamChunk::Waiting(_)));
            if started && r.status(&id) == Some(ShiftStatus::Starting) {
                r.set_status(&id, ShiftStatus::Running);
            }
        }
        Msg::ToolCallRequested { shift, call } => {
            let entry = map([
                ("id", s(&call.id.0.to_string())),
                ("shift", s(&shift.to_string())),
                ("name", s(&call.name)),
                ("input", r.store.tool_input(&call.input)),
                ("approved", Value::Bool(!call.needs_permission)),
            ]);
            r.put(TOOLS_PENDING, pushed(r.cur(TOOLS_PENDING), entry));
            r.log("info", &format!("tool {} requested", call.name));
            let input = serde_json::to_string_pretty(&call.input).unwrap_or_default();
            r.event(
                &shift.to_string(),
                Ev::Tool(Tool {
                    call: call.id.0.to_string(),
                    name: call.name.to_string(),
                    summary: tool_summary(&call.name, &call.input),
                    input: input.chars().take(OUTPUT_KEEP).collect(),
                    done: None,
                }),
            );
            // `ask_user` parks the shift until the user answers.
            let id = shift.to_string();
            if call.name == "ask_user"
                && matches!(
                    r.status(&id),
                    Some(ShiftStatus::Running | ShiftStatus::Starting)
                )
            {
                r.set_status(&id, ShiftStatus::WaitingUser);
            }
        }
        Msg::ToolCallFinished {
            shift,
            call_id,
            result,
            duration,
        } => {
            let key = call_id.0.to_string();
            let pending = as_list(r.cur(TOOLS_PENDING)).to_vec();
            // The route a write tool named, for the line logged below.
            let written = pending
                .iter()
                .find(|p| get(p, "id").and_then(as_str) == Some(&key))
                .and_then(|p| get(p, "input"))
                .and_then(|i| get(i, "name"))
                .and_then(as_str)
                .map(str::to_owned);
            let name = pending
                .iter()
                .find(|p| get(p, "id").and_then(as_str) == Some(&key))
                .and_then(|p| get(p, "name"))
                .and_then(as_str)
                .unwrap_or("tool")
                .to_owned();
            let rest: Vec<Value> = pending
                .into_iter()
                .filter(|p| get(p, "id").and_then(as_str) != Some(&key))
                .collect();
            r.put(TOOLS_PENDING, list(rest));
            if let Some(entry) = r.transcript_id(&shift.to_string()) {
                let output: String = result.content.chars().take(OUTPUT_KEEP).collect();
                let done = Done {
                    ok: !result.is_error,
                    ms: duration.as_millis() as u64,
                    bytes: result.content.len(),
                    output,
                };
                r.store.finish_tool(entry, &key, done);
                r.bump(&shift.to_string(), entry);
            }
            let ok = if result.is_error { "failed" } else { "ok" };
            r.log("info", &format!("{name} {ok} {} ms", duration.as_millis()));
            let id = shift.to_string();
            // A write the owner allowed and the server accepted (a refusal says `· error` in the
            // wrapper's header).
            if let (true, Some(wf), false) = (
                crate::mcp::asks_every_time(&name),
                written,
                result.is_error || result.content.contains("· error]"),
            ) {
                let who = r.driver_of(&id);
                r.log("info", &format!("route {wf} written by {who}"));
            }
            if name == "ask_user" && r.status(&id) == Some(ShiftStatus::WaitingUser) {
                r.set_status(&id, ShiftStatus::Running);
            }
            if !result.artifacts.is_empty() {
                let mut found = as_list(
                    get(r.cur(&shift_key(&id, "meta")), "artifacts").unwrap_or(&Value::Null),
                )
                .to_vec();
                for a in &result.artifacts {
                    found.push(map([
                        ("name", s(&a.name)),
                        ("kind", s(&a.kind)),
                        ("path", s(&a.path.to_string_lossy())),
                    ]));
                }
                let meta = with(r.cur(&shift_key(&id, "meta")), "artifacts", list(found));
                r.put(shift_key(&id, "meta"), meta);
            }
            match result.progress {
                Some(Progress::Fraction(f)) => {
                    r.put(shift_key(&id, "progress"), Value::F64(f64::from(f)))
                }
                Some(Progress::Done) => r.put(shift_key(&id, "progress"), Value::F64(1.0)),
                Some(Progress::Indeterminate) => r.put(shift_key(&id, "progress"), Value::Null),
                None => {}
            }
        }
        Msg::PermissionNeeded { request } => {
            let entry = map([
                ("id", s(&request.id.to_string())),
                ("driver", s(request.driver.as_str())),
                ("shift", s(&request.shift.to_string())),
                ("call", s(&request.call.0.to_string())),
                ("tool", s(&request.tool)),
                ("summary", r.store.inline_or_handle(&request.summary)),
            ]);
            r.put(PERMISSIONS_OPEN, pushed(r.cur(PERMISSIONS_OPEN), entry));
            r.open_modal("permission");
            r.set_status(request.shift, ShiftStatus::WaitingPermission(request.id));
            let call = request.call.0.to_string();
            let pending: Vec<Value> = as_list(r.cur(TOOLS_PENDING))
                .iter()
                .map(|p| {
                    if get(p, "id").and_then(as_str) == Some(&call) {
                        with(p, "approved", Value::Bool(false))
                    } else {
                        p.clone()
                    }
                })
                .collect();
            r.put(TOOLS_PENDING, list(pending));
        }
        Msg::PermissionDecided { id, decision, .. } => r.decide(*id, *decision),
        Msg::ShiftFinished { shift, result } => {
            let id = shift.to_string();
            r.set_status(&id, result.status);
            r.put(shift_key(&id, "turns"), n(result.turns));
            r.put(shift_key(&id, "usage"), usage_abs(&result.usage));
            if result.status == ShiftStatus::Completed {
                r.put(shift_key(&id, "progress"), Value::F64(1.0));
            }
            let meta = with(r.cur(&shift_key(&id, "meta")), "ended_at", n(r.env.now_ms));
            r.put(shift_key(&id, "meta"), meta);
            if let Some(entry) = r.transcript_id(&id) {
                r.store.evict_finished(entry);
                let (blocks, tail) = r.store.handles(entry);
                r.put(shift_key(&id, "blocks"), Value::Handle(blocks));
                r.put(shift_key(&id, "tail"), Value::Handle(tail));
            }
            let who = r.driver_of(&id);
            r.log_row(
                "info",
                &who,
                Some(id.clone()),
                &format!("finished {}", result.status.as_value()),
                Vec::new(),
            );
            // The route author ends with its TOML in a fenced block; the last one is the
            // draft `/route save` writes, if it validates against the roster we have.
            let fenced = result
                .summary
                .rsplit_once("```toml")
                .and_then(|(_, after)| after.split_once("```"));
            if let (true, true, Some((body, _))) = (
                result.driver.as_str() == "route-author",
                result.status == ShiftStatus::Completed,
                fenced,
            ) {
                let toml = body.trim_start_matches('\n');
                let roster: Vec<DriverName> = as_list(r.cur(DRIVERS_DEFS))
                    .iter()
                    .filter_map(|d| get(d, "name").and_then(as_str))
                    .filter_map(|name| DriverName::new(name).ok())
                    .collect();
                let (ok, line) = route::summarise(toml, "draft", &roster);
                if ok {
                    r.put(
                        ROUTE_DRAFT,
                        map([
                            ("toml", r.store.inline_or_handle(toml)),
                            ("summary", s(&line)),
                        ]),
                    );
                }
                r.log(
                    if ok { "info" } else { "warn" },
                    &format!("route draft: {line}"),
                );
            }
            r.cancel_queued_below(&id);
        }
        Msg::ShiftFailed { shift, error } => {
            let id = shift.to_string();
            r.set_status(&id, ShiftStatus::Failed);
            r.put(
                shift_key(&id, "error"),
                map([
                    ("kind", s(error.kind.as_str())),
                    ("message", s(&error.message)),
                    ("retryable", Value::Bool(error.retryable)),
                ]),
            );
            r.event(
                &id,
                Ev::Note {
                    error: true,
                    text: format!("failed: {}: {}", error.kind.as_str(), error.message),
                },
            );
            let who = r.driver_of(&id);
            r.log_row(
                "error",
                &who,
                Some(id.clone()),
                &format!("failed: {}", error.kind.as_str()),
                Vec::new(),
            );
            r.cancel_queued_below(&id);
        }
        Msg::UsageUpdate { shift, usage } => r.put(shift_key(shift, "usage"), usage_abs(usage)),
        Msg::HookFired {
            shift,
            event,
            outcome,
        } => {
            let shift_s = shift.map(|x| x.to_string());
            let mut removed = false;
            let due: Vec<Value> = as_list(r.cur(HOOKS_DUE))
                .iter()
                .filter(|h| {
                    let same = get(h, "event").and_then(as_str) == Some(event.as_str())
                        && get(h, "shift").and_then(as_str) == shift_s.as_deref();
                    let drop = same && !removed;
                    removed |= drop;
                    !drop
                })
                .cloned()
                .collect();
            r.put(HOOKS_DUE, list(due));
            // A hook that failed to run says so (`hook error: <name>`); one that ran just
            // reports its exit code.
            match &outcome.message {
                Some(m) if m.starts_with("hook error: ") => r.log("warn", m),
                _ if *event == crate::msg::HookEvent::Checkpoint && outcome.exit_code == 2 => {
                    r.log("info", "instructor skipped: the checkpoint hook exited 2")
                }
                _ => r.log(
                    "info",
                    &format!("hook {} exit {}", event.as_str(), outcome.exit_code),
                ),
            }
        }
        Msg::NavigatorAnswered {
            junction,
            question,
            answer,
        } => {
            let junctions = as_i64(r.cur(NAVIGATOR_JUNCTIONS))
                .unwrap_or(0)
                .max(junction.0 as i64);
            r.put(NAVIGATOR_JUNCTIONS, n(junctions));
            r.put(
                navigator_last(question.kind.as_str()),
                map([
                    ("choice", s(&answer.choice)),
                    // Four decimals: an `f32` widened to `f64` would carry noise (0.94 would be
                    // 0.9399999976...) into the graph, the snapshots and the screen.
                    ("p", Value::F64((f64::from(answer.p) * 1e4).round() / 1e4)),
                    ("verdict", s(answer.verdict.as_str())),
                    ("source", s(answer.source.as_str())),
                    ("latency_ms", n(answer.latency.as_millis() as u64)),
                    ("at", n(r.env.now_ms)),
                ]),
            );
            let queue: Vec<Value> = as_list(r.cur(NAVIGATOR_QUEUE))
                .iter()
                .filter(|q| get(q, "junction").and_then(as_i64) != Some(junction.0 as i64))
                .cloned()
                .collect();
            r.put(NAVIGATOR_QUEUE, list(queue));
            r.log_row(
                "info",
                "navigator",
                None,
                &format!(
                    "{} → {}",
                    question.kind.as_str().replace('_', " "),
                    answer.choice
                ),
                vec![
                    ("p", Value::F64((f64::from(answer.p) * 1e4).round() / 1e4)),
                    ("verdict", s(answer.verdict.as_str())),
                ],
            );
        }
        Msg::CheckpointHit { checkpoint, .. } => {
            let a = with(
                r.cur(INSTRUCTOR_STATE),
                "active_checkpoint",
                s(checkpoint.name()),
            );
            r.put(INSTRUCTOR_STATE, with(&a, "status", s("reading")));
            let what = checkpoint.name().replace('_', " ");
            r.log_row(
                "info",
                "instructor",
                None,
                &format!("{what} · reading full session"),
                Vec::new(),
            );
        }
        Msg::InstructorSpoke {
            checkpoint,
            advice,
            tokens_read,
        } => {
            let st = r.cur(INSTRUCTOR_STATE).clone();
            let calls = get(&st, "calls").and_then(as_i64).unwrap_or(0) + 1;
            let read = get(&st, "tokens_read").and_then(as_i64).unwrap_or(0) + *tokens_read as i64;
            let st = with(&st, "calls", n(calls));
            let st = with(&st, "tokens_read", n(read));
            let st = with(&st, "status", s("on_call"));
            let st = with(&st, "advice_tick", n(as_i64(r.cur(TICK)).unwrap_or(0)));
            r.put(
                INSTRUCTOR_STATE,
                with(&st, "active_checkpoint", Value::Null),
            );
            let mut all = as_list(r.cur(INSTRUCTOR_ADVICE)).to_vec();
            all.push(r.store.inline_or_handle(advice));
            let skip = all.len().saturating_sub(ADVICE_KEEP);
            r.put(INSTRUCTOR_ADVICE, list(all.split_off(skip)));
            let what = checkpoint.name().replace('_', " ");
            r.log_row(
                "info",
                "instructor",
                None,
                &format!("{what} · advice sent"),
                Vec::new(),
            );
        }
        Msg::Compacted { shift, pre_tokens } => {
            r.event(
                &shift.to_string(),
                Ev::Compact {
                    pre_tokens: *pre_tokens,
                },
            );
            if r.status(&shift.to_string()) == Some(ShiftStatus::Compacting) {
                r.set_status(shift, ShiftStatus::Running);
            }
            r.log("info", "compacted");
        }
        Msg::TransferWritten { path } => {
            let p = path.to_string_lossy();
            r.put(
                TRANSFER_LATEST,
                map([
                    ("path", r.store.inline_or_handle(&p)),
                    ("at", n(r.env.now_ms)),
                ]),
            );
            r.log("info", "transfer written");
        }
        Msg::DriversReloaded { defs, warnings } => {
            r.put(
                DRIVERS_DEFS,
                list(defs.iter().map(|d| def_summary(r.store, d)).collect()),
            );
            r.put(
                DRIVERS_WARNINGS,
                list(warnings.iter().map(|w| s(w)).collect()),
            );
            r.log("info", &format!("{} drivers loaded", defs.len()));
        }
        Msg::Said { text } => r.log("info", text),
        Msg::RunsLoaded { title, text } => {
            r.put(
                RECORDED_SHOWN,
                map([
                    ("title", s(title)),
                    ("text", r.store.inline_or_handle(text)),
                ]),
            );
        }
        Msg::RoutesLoaded { rows, shown, said } => {
            let row = |w: &RouteRow| {
                map([
                    ("name", s(&w.name)),
                    ("scope", s(&w.scope)),
                    ("description", s(&w.description)),
                    ("drivers", list(w.drivers.iter().map(|a| s(a)).collect())),
                    ("error", w.error.as_deref().map_or(Value::Null, s)),
                    ("runner", w.runner.as_deref().map_or(Value::Null, s)),
                    ("bundle", w.bundle.as_deref().map_or(Value::Null, s)),
                    ("all_attached", Value::Bool(w.all_attached)),
                    ("without_lead", Value::Bool(w.without_lead)),
                ])
            };
            r.put(ROUTES, list(rows.iter().map(row).collect()));
            if let Some(w) = shown {
                r.put(
                    ROUTE_SHOWN,
                    map([
                        ("name", s(&w.name)),
                        ("text", r.store.inline_or_handle(&w.text)),
                        ("summary", s(&w.summary)),
                    ]),
                );
            }
            if let Some(said) = said {
                r.log("info", said);
            }
        }
        Msg::AccountsReloaded { accounts } => {
            let items = accounts
                .iter()
                .map(account_value)
                .collect::<Result<Vec<_>, _>>()?;
            r.put(ACCOUNTS, list(items));
            r.log("info", &format!("{} accounts loaded", accounts.len()));
        }
        Msg::AccountOpDone {
            op, account, ok, ..
        } => {
            // The line the screen shows can carry a provider's words, so only the outcome is logged.
            let level = if *ok { "info" } else { "warn" };
            r.log(
                level,
                &format!(
                    "account {op} {account}: {}",
                    if *ok { "done" } else { "failed" }
                ),
            );
        }
        // Shown by the modal that asked for it, which reads the message itself.
        Msg::AccountPrompt { .. } => {}
        Msg::IoError { context, .. } => {
            // A compaction that failed leaves the shift running again (`Compact` set `compacting`).
            if let Some(shift) = context.strip_prefix("compacting ") {
                if r.status(shift) == Some(ShiftStatus::Compacting) {
                    r.set_status(shift, ShiftStatus::Running);
                }
            }
            r.log("error", &format!("io error in {context}"))
        }
        Msg::Shutdown { reason } => r.put(SHUTDOWN, s(reason.as_str())),
        Msg::ShiftSwitched {
            shift,
            from,
            to,
            model,
        } => {
            let id = shift.to_string();
            if r.shift_exists(&id) {
                let meta = r.cur(&shift_key(&id, "meta")).clone();
                let meta = with(&with(&meta, "model", s(&model.0)), "account", s(&to.0));
                // The card reads this to show `↷ <account>` for the turn.
                r.put(
                    shift_key(&id, "meta"),
                    with(&meta, "fallback_from", s(&from.0)),
                );
                r.log(
                    "info",
                    &format!("{id}: account {} -> {} ({})", from.0, to.0, model.0),
                );
            }
        }
        Msg::ModelSwitched { id, target, to } => {
            let assist = r.now(SESSION_ASSIST);
            let rest: Vec<Value> = as_list(get(&assist, "pending").unwrap_or(&NULL))
                .iter()
                .filter(|p| get(p, "id").and_then(as_i64) != i64::try_from(*id).ok())
                .cloned()
                .collect();
            let mut assist = with(&assist, "pending", list(rest));
            match to {
                Err(why) => r.log("warn", &format!("model: {why}")),
                Ok(chosen) => {
                    let who = target.label();
                    match (target, chosen) {
                        (ModelTarget::Instructor | ModelTarget::Navigator, chosen) => {
                            let key = if *target == ModelTarget::Instructor {
                                "instructor"
                            } else {
                                "navigator"
                            };
                            let seat = get(&assist, key).cloned().unwrap_or(Value::Null);
                            let mut seat = with(&seat, "enabled", Value::Bool(chosen.is_some()));
                            // The instructor's label is its model; the navigator's is a name from config.
                            if let (ModelTarget::Instructor, Some((m, _))) = (target, chosen) {
                                seat = with(&seat, "label", s(&m.0));
                            }
                            assist = with(&assist, key, seat);
                        }
                        (_, None) => r.log("warn", &format!("model: {who} cannot be turned off")),
                        (_, Some(_)) => {}
                    }
                    if let Some((m, account)) = chosen {
                        let shift = match target {
                            ModelTarget::Run(shift) => Some(shift.to_string()),
                            ModelTarget::Lead => as_list(r.cur(SHIFTS_ORDER))
                                .iter()
                                .filter_map(as_str)
                                .find(|id| {
                                    get(r.cur(&shift_key(id, "meta")), "role").and_then(as_str)
                                        == Some("lead")
                                })
                                .map(str::to_owned),
                            _ => None,
                        };
                        if let Some(shift) = shift {
                            let meta = r.cur(&shift_key(&shift, "meta")).clone();
                            let meta =
                                with(&with(&meta, "model", s(&m.0)), "account", s(&account.0));
                            r.put(shift_key(&shift, "meta"), meta);
                        }
                        r.log("info", &format!("model: {who} -> {} ({})", m.0, account.0));
                    } else if matches!(target, ModelTarget::Instructor | ModelTarget::Navigator) {
                        r.log("info", &format!("model: {who} -> off"));
                    }
                }
            }
            r.put(SESSION_ASSIST, assist);
        }
    }
    Ok(())
}
