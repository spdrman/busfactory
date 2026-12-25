//! A driver session that is already open, attached to this busfactory session (#322, Phase 1 spike).
//!
//! Two directions share one attachment. The driver controls busfactory through the tools #274 added
//! plus a read-only `present`, and busfactory runs a stop on the driver: the stop is queued here, the
//! driver pulls it (`next_stop`) and answers (`stop_result`). Nothing here pushes: the pull leg is
//! the one every MCP client has, and a hook at turn end only reminds the driver to pull.
//!
//! Every rule that is not about drawing lives here so one test file can hold it: the session has
//! to opt in, the keyboard accepts the attachment and the first panel with a code a client cannot
//! type, one attachment, one stop in flight, a deadline, a late or reused token is refused, the
//! driver may decline, a client that goes away fails its stops, and a session that descends from
//! this one cannot attach back. Time is passed in, never read.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use ulid::Ulid;

/// How long a request waits for the keyboard.
pub const ACCEPT_WITHIN: Duration = Duration::from_secs(60);
/// A lineage this long (or longer) cannot attach: a busfactory session may be driven by a driver
/// that is itself driven by none, so a chain has depth 1 at most.
pub const MAX_LINEAGE: usize = 1;
/// The most a panel's title, message, table and cells hold.
const TITLE_MAX: usize = 80;
const MESSAGE_MAX: usize = 4096;
const ROWS_MAX: usize = 30;
const COLS_MAX: usize = 8;
const CELL_MAX: usize = 80;
/// How long a stop has to be answered when nobody says otherwise (the keyboard's `/attach stop`
/// and a route's attached stop).
pub const STOP_WITHIN: Duration = Duration::from_secs(10 * 60);
/// The most a stop's summary keeps.
const SUMMARY_MAX: usize = 16 * 1024;
/// Where a cancel got to for a stop the session had already pulled (#346). The pull leg cannot
/// push, so the interrupt waits for the session's next call and is shown to it once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    None,
    Pending,
    Seen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopState {
    Queued,
    Delivered,
    Done,
    Declined,
    Failed,
    Cancelled,
    TimedOut,
    Unavailable,
}

impl StopState {
    pub fn as_str(self) -> &'static str {
        match self {
            StopState::Queued => "queued",
            StopState::Delivered => "delivered",
            StopState::Done => "done",
            StopState::Declined => "declined",
            StopState::Failed => "failed",
            StopState::Cancelled => "cancelled",
            StopState::TimedOut => "timed_out",
            StopState::Unavailable => "unavailable",
        }
    }

    fn open(self) -> bool {
        matches!(self, StopState::Queued | StopState::Delivered)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reported {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub journey: String,
    pub route: String,
    pub stop: String,
}

pub fn pick_report<'a>(
    unclaimed: &mut Vec<&'a Value>,
    route: &str,
    key: &str,
    driver: &str,
) -> Option<&'a Value> {
    let by_id = unclaimed
        .iter()
        .position(|r| r["stop"] == key && r["route"] == route)
        .or_else(|| {
            unclaimed
                .iter()
                .position(|r| r["stop"].is_null() && r["name"] == driver)
        })?;
    Some(unclaimed.remove(by_id))
}

fn safe_journey_name(journey: &str) -> bool {
    !journey.is_empty()
        && journey.len() <= 200
        && !journey.starts_with('.')
        && journey
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn telemetry_text(row: &Value) -> String {
    let calls = row["tool_calls"]
        .as_u64()
        .map_or("tool calls not reported".to_owned(), |n| {
            format!("tool calls {n}")
        });
    let tokens = match (
        row["tokens"]["input"].as_u64(),
        row["tokens"]["output"].as_u64(),
    ) {
        (None, None) => "tokens not reported".to_owned(),
        (i, o) => format!(
            "tokens {}, {}",
            i.map_or("input not reported".to_owned(), |n| format!("{n} in")),
            o.map_or("output not reported".to_owned(), |n| format!("{n} out"))
        ),
    };
    format!("{calls}, {tokens}, cost not reported")
}

/// One stop busfactory asked the attached session to carry out.
#[derive(Clone, Debug)]
pub struct Stop {
    pub about: Option<About>,
    pub token: String,
    /// The client whose session the stop was queued for.
    pub client: String,
    pub name: String,
    pub prompt: String,
    pub state: StopState,
    pub summary: String,
    queued: Instant,
    delivered: Option<Instant>,
    /// When the session said it began (`stop_ack`).
    started: Option<Instant>,
    /// Tool calls the session reported against this stop's token, by name (capped), and how many.
    calls: Vec<String>,
    call_count: u32,
    reported: Option<Reported>,
    pub interrupt: Interrupt,
    ended: Option<Instant>,
    deadline: Instant,
}

impl Stop {
    /// What busfactory knows about the stop and how well, with the EPIC A labels: `visibility` is
    /// observed, correlated, inferred or unavailable; a number also says its `quality`.
    pub fn evidence(&self) -> Value {
        let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_millis() as u64;
        let unavailable = |why: &str| json!({"visibility": "unavailable", "why": why});
        let mut ev = json!({
            "dispatched": {"visibility": "observed", "source": "busfactory"},
            "received": match self.delivered {
                Some(_) => json!({"visibility": "observed", "source": "next_stop answered"}),
                None => unavailable("the session never pulled it"),
            },
            "started": match self.started {
                Some(at) => json!({"visibility": "observed", "source": "stop_ack", "after_ms": ms(self.queued, at)}),
                None => unavailable("the session sent no stop_ack"),
            },
            "tool_calls": if self.call_count == 0 {
                unavailable("not reported: the session sent no stop_tool_call")
            } else {
                json!({"visibility": "correlated", "source": "stop_tool_call by stop token, reported by the session", "count": self.call_count, "names": self.calls})
            },
            "summary": {"visibility": "inferred", "source": "driver reported"},
            "tokens": self.tokens_evidence(),
            "model": match self.reported.as_ref().and_then(|r| r.model.as_ref()) {
                Some(m) => json!({"visibility": "reported", "source": "stop_ack or stop_result, reported by the session", "value": m}),
                None => unavailable("not reported: the session sent no model"),
            },
            "cost": {"visibility": "unavailable", "quality": "unknown", "why": "not reported: busfactory has no price for an attached session"},
        });
        if self.interrupt != Interrupt::None {
            ev["interrupt"] = json!({"visibility": "observed", "source": "busfactory", "shown_to_session": self.interrupt == Interrupt::Seen});
        }
        if let Some(end) = self.ended {
            ev["duration_ms"] = json!({"visibility": "observed", "quality": "derived", "value": ms(self.queued, end)});
        }
        ev
    }

    fn tokens_evidence(&self) -> Value {
        let r = self.reported.as_ref();
        let (input, output) = (
            r.and_then(|r| r.input_tokens),
            r.and_then(|r| r.output_tokens),
        );
        if input.is_none() && output.is_none() {
            return json!({"visibility": "unavailable", "quality": "unknown", "why": "not reported: the session sent no token counts"});
        }
        let total = input.zip(output).map(|(i, o)| i.saturating_add(o));
        json!({"visibility": "reported", "quality": "reported", "source": "stop_ack or stop_result, reported by the session", "input": input, "output": output, "total": total})
    }

    pub fn telemetry_line(&self) -> String {
        telemetry_text(&self.row())
    }

    pub fn row(&self) -> Value {
        let tool_calls = if self.call_count == 0 {
            json!("not reported")
        } else {
            json!(self.call_count)
        };
        let tokens = match self
            .reported
            .as_ref()
            .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
        {
            Some(r) => json!({"input": r.input_tokens, "output": r.output_tokens}),
            None => json!("not reported"),
        };
        let mut row = json!({"token": self.token, "name": self.name, "state": self.state.as_str(), "tool_calls": tool_calls, "tokens": tokens});
        if let Some(about) = &self.about {
            row["stop"] = json!(about.stop);
            row["route"] = json!(about.route);
        }
        row
    }
}

/// What a panel shows: plain text, already cut and cleaned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presented {
    pub client: String,
    pub title: String,
    pub message: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug)]
pub enum Shown {
    Now(Presented),
    /// The first panel of a client waits for the keyboard.
    Pending {
        code: String,
        /// Given with the first answer only (#492); `None` when the request was already there.
        claim: Option<String>,
    },
}

#[derive(Debug)]
pub enum Accepted {
    Attached {
        id: String,
        client: String,
    },
    Present(Presented),
    /// The client's connection had closed before the keyboard answered (#492): it is accepted,
    /// and it is attached or shown when it asks again.
    Left {
        client: String,
    },
}

enum Wants {
    Attach {
        label: String,
        pid: Option<u32>,
        cwd: String,
        /// What the session says its stops need, shown at the keyboard when it asks.
        requires: Vec<String>,
        /// The model the client declared; shown as declared, and only a routing label.
        model: String,
        /// How many stops it will hold at once, after the config's cap, and what it asked for (#532).
        capacity: usize,
        asked: usize,
    },
    Present(Presented),
}

struct Pending {
    code: String,
    client: String,
    since: Instant,
    /// When the client's connection closed with this request still waiting (#492).
    left: Option<Instant>,
    /// The hash of the claim the first answer gave the client (#492). Another process that only
    /// reuses the name does not have it, so it cannot take the request over once the client left.
    claim: [u8; 32],
    wants: Wants,
}

struct Attachment {
    id: String,
    client: String,
    requires: Vec<String>,
}

/// A client the keyboard accepted (#474). Only a hash of its token is kept, bound to the client
/// name and this process's boot nonce; the token itself waits in `handout` until the client
/// collects it, once.
struct Grant {
    client: String,
    /// Where and on what the client said it runs, so a resume registers it the same way.
    cwd: String,
    model: String,
    capacity: usize,
    hash: [u8; 32],
    attach: bool,
    present: bool,
    handout: Option<String>,
    /// The hash of the claim of the request this grant answers (#492): the token is only handed to
    /// the process that holds it once the client's connection closed.
    claim: [u8; 32],
    /// When the connection closed with the token still uncollected; the grant expires from there.
    away: Option<Instant>,
}

/// What the accept pop-up shows for the request that waits for the keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub client: String,
    pub wants: &'static str,
    pub code: String,
    /// The client's connection closed before anyone answered (#492).
    pub left: bool,
}

/// The hash a token is kept as: the boot nonce and the client name go in with it, so a token is
/// good for one client of this process only.
fn digest(boot: &str, client: &str, token: &str) -> [u8; 32] {
    Sha256::digest(format!("{boot}\0{client}\0{token}")).into()
}

/// What a route journey asks the session's loop, which owns the registry (#353).
pub enum Dispatch {
    /// Is a session attached and free? Asked before a route with an attached stop starts.
    Check(tokio::sync::oneshot::Sender<Result<(), String>>),
    /// One stop for the attached session. The reply comes when the stop ends, whichever way.
    Stop {
        name: String,
        prompt: String,
        within: Duration,
        /// The pool session the stop was placed on; `None` takes the first one that is free.
        session: Option<String>,
        about: Option<About>,
        reply: tokio::sync::oneshot::Sender<Result<StopEnd, String>>,
    },
}

/// How a stop the route handed to the attached session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopEnd {
    pub token: String,
    pub state: StopState,
    pub summary: String,
    pub telemetry: String,
}

pub struct Attachments {
    attach_on: bool,
    present_on: bool,
    /// Set at the keyboard while the session runs; it wins over `--control-permission`.
    permission: Option<bool>,
    /// The accept pop-up (on unless the keyboard turns it off).
    popup: bool,
    boot: String,
    grants: Vec<Grant>,
    kick: Option<tokio::sync::broadcast::Sender<String>>,
    lineage: String,
    pending: Option<Pending>,
    /// Every accepted session, in the order they were accepted; each is also in the pool.
    attachments: Vec<Attachment>,
    pool: Arc<crate::attach_pool::Shared>,
    /// The most stops one session may declare it holds at once (`[control] attach_capacity_max`).
    capacity_max: usize,
    /// The client whose first panel the keyboard allowed.
    presenter: Option<String>,
    stops: Vec<Stop>,
    traces: Option<std::path::PathBuf>,
    /// Route stops waiting for their end, by stop token.
    waiting: Vec<(
        String,
        tokio::sync::oneshot::Sender<Result<StopEnd, String>>,
    )>,
}

/// Printable text only: no control character (an escape sequence cannot be drawn), no bidi or
/// zero-width mark, cut to `max` characters. `lines` keeps newlines.
pub fn clean(text: &str, max: usize, lines: bool) -> String {
    text.chars()
        .filter(|c| {
            (*c == '\n' && lines)
                || !(c.is_control()
                    || matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        })
        .take(max)
        .collect()
}

/// A fresh claim and the hash that is kept of it (#492).
fn new_claim() -> (String, [u8; 32]) {
    let claim = format!(
        "clm-{}",
        rand::random::<[u8; 32]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let hash = Sha256::digest(&claim).into();
    (claim, hash)
}

/// Whether `given` is the claim `hash` was made from (#492), compared in constant time.
fn claimed(hash: &[u8; 32], given: Option<&str>) -> bool {
    given.is_some_and(|c| {
        let got: [u8; 32] = Sha256::digest(c).into();
        bool::from(got.ct_eq(hash))
    })
}

fn code() -> String {
    Ulid::new().to_string().chars().skip(22).take(4).collect()
}

impl Attachments {
    /// `attach` and `present` are `--control-attach` and `--control-present`.
    pub fn new(attach: bool, present: bool) -> Self {
        Self {
            attach_on: attach,
            present_on: present,
            permission: None,
            popup: true,
            boot: format!("boot-{}", Ulid::new()),
            grants: Vec::new(),
            kick: None,
            lineage: format!("lin-{}", Ulid::new()),
            pending: None,
            attachments: Vec::new(),
            pool: Arc::new(crate::attach_pool::Shared::new(
                crate::Limits::default().max_concurrent_shifts as usize,
            )),
            // `[control] attach_capacity_max` when the config does not say.
            capacity_max: 16,
            presenter: None,
            stops: Vec::new(),
            traces: None,
            waiting: Vec::new(),
        }
    }

    pub fn with_traces(mut self, traces: Option<std::path::PathBuf>) -> Self {
        self.traces = traces;
        self
    }

    fn record_for_inspect(&self, journey: &str) {
        let Some(root) = self.traces.as_ref().filter(|_| safe_journey_name(journey)) else {
            return;
        };
        let rows: Vec<Value> = self
            .stops
            .iter()
            .filter_map(|s| {
                let about = s.about.as_ref().filter(|a| a.journey == journey)?;
                Some(json!({"stop": about.stop, "driver": s.name, "state": s.state.as_str(), "telemetry": s.telemetry_line()}))
            })
            .collect();
        let dir = root.join(journey);
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| {
                std::fs::write(
                    dir.join("attached.json.tmp"),
                    Value::Array(rows).to_string(),
                )
            })
            .and_then(|()| {
                std::fs::rename(dir.join("attached.json.tmp"), dir.join("attached.json"))
            });
        drop(written);
    }

    /// A route journey asks for a check or hands over a stop. The returned line is for the log.
    pub fn handle(&mut self, ask: Dispatch, now: Instant) -> Option<String> {
        match ask {
            Dispatch::Check(reply) => {
                self.expire(now);
                let idle = self.attachments.iter().any(|a| self.has_room(&a.client));
                let free = match self.stops.iter().find(|s| s.state.open()) {
                    _ if !self.attach_on => {
                        Err("this session was not started with --control-attach".to_owned())
                    }
                    _ if self.attachments.is_empty() => Err(
                        "no attached session: a session attaches with busfactory_attach and the keyboard accepts it"
                            .to_owned(),
                    ),
                    Some(s) if !idle => {
                        Err(format!("busy: stop {} is in flight on the attached session", s.token))
                    }
                    _ => Ok(()),
                };
                let _ = reply.send(free);
                None
            }
            Dispatch::Stop { reply, .. } if reply.is_closed() => {
                // The route was cancelled while the stop waited in the channel.
                None
            }
            Dispatch::Stop {
                name,
                prompt,
                within,
                session,
                about,
                reply,
            } => match self.dispatch(session.as_deref(), &name, &prompt, within, now) {
                Ok(token) => {
                    if let Some(stop) = self.stops.iter_mut().find(|s| s.token == token) {
                        stop.about = about;
                    }
                    self.waiting.push((token.clone(), reply));
                    Some(format!(
                        "route stop {token} ({}) queued for the attached session",
                        clean(&name, 40, false)
                    ))
                }
                Err(why) => {
                    let _ = reply.send(Err(why));
                    None
                }
            },
        }
    }

    /// Ends what ran out of time, then answers every route stop that has ended. A stop whose
    /// route stopped waiting (it was cancelled) is cancelled here, and queues an interrupt
    /// for it. The lines are for the log.
    pub fn settle(&mut self, now: Instant) -> Vec<String> {
        let mut notes = self.expire(now);
        let mut i = 0;
        while i < self.waiting.len() {
            let Some(stop) = self.stops.iter_mut().find(|s| s.token == self.waiting[i].0) else {
                self.waiting.remove(i);
                continue;
            };
            if stop.state.open() && self.waiting[i].1.is_closed() {
                let said = Self::interrupt_stop(stop, now);
                notes.push(format!("{said} (its route was cancelled)"));
            }
            if stop.state.open() {
                i += 1;
                continue;
            }
            let end = StopEnd {
                token: stop.token.clone(),
                state: stop.state,
                summary: stop.summary.clone(),
                telemetry: stop.telemetry_line(),
            };
            let _ = self.waiting.remove(i).1.send(Ok(end));
        }
        notes
    }

    /// Where a revoke tells the control socket to close a client's connection (#474).
    pub fn set_kick(&mut self, tx: tokio::sync::broadcast::Sender<String>) {
        self.kick = Some(tx);
    }

    pub fn attach_on(&self) -> bool {
        self.attach_on
    }

    pub fn present_on(&self) -> bool {
        self.present_on
    }

    /// The runtime setting of `--control-permission`, once the keyboard has set one.
    pub fn permission(&self) -> Option<bool> {
        self.permission
    }

    pub fn set_popup(&mut self, on: bool) {
        self.popup = on;
    }

    /// Switches one control flag (`attach`, `present` or `permission`). The line is for the log.
    pub fn set_flag(&mut self, flag: &str, on: bool) -> Result<String, String> {
        let state = if on { "on" } else { "off" };
        match flag {
            "attach" => {
                self.attach_on = on;
                if !on {
                    for client in self
                        .attachments
                        .iter()
                        .map(|a| a.client.clone())
                        .collect::<Vec<_>>()
                    {
                        self.detach(&client);
                    }
                    self.pending
                        .take_if(|p| matches!(p.wants, Wants::Attach { .. }));
                }
            }
            "present" => {
                self.present_on = on;
                if !on {
                    self.presenter = None;
                    self.pending
                        .take_if(|p| matches!(p.wants, Wants::Present(_)));
                }
            }
            "permission" => self.permission = Some(on),
            _ => {
                return Err("/attach control <attach|present|permission> <on|off>, or save".into())
            }
        }
        Ok(format!("control {flag} {state} at the keyboard"))
    }

    /// The request the pop-up is for, while the pop-up is on.
    pub fn waiting(&self) -> Option<Waiting> {
        let p = self.pending.as_ref().filter(|_| self.popup)?;
        Some(Waiting {
            client: p.client.clone(),
            wants: match p.wants {
                Wants::Attach { .. } => "attach this session",
                Wants::Present(_) => "show panels",
            },
            code: p.code.clone(),
            left: p.left.is_some(),
        })
    }

    /// Whether a first request opens the pop-up (it is on).
    pub fn waiting_allowed(&self) -> bool {
        self.popup
    }

    /// Whether the client's panels already show without asking.
    pub fn presenting(&self, client: &str) -> bool {
        self.presenter.as_deref() == Some(client)
    }

    /// Who is accepted and what for, one line. `controller` is the client that holds the controller
    /// slot, `connected` everyone on the socket (#479).
    pub fn list(&self, controller: Option<&str>, connected: &[String]) -> String {
        let mut parts = vec![format!("controller: {}", controller.unwrap_or("none"))];
        if !connected.is_empty() {
            parts.push(format!("connected: {}", connected.join(", ")));
        }
        for g in &self.grants {
            let what: Vec<&str> = [(g.attach, "attach"), (g.present, "present")]
                .iter()
                .filter_map(|(on, n)| on.then_some(*n))
                .collect();
            parts.push(format!("accepted: {} ({})", g.client, what.join(", ")));
        }
        if self.grants.is_empty() {
            parts.push("nobody is accepted".into());
        }
        parts.join("; ")
    }

    /// The token a client was just accepted with, once. After this only its hash is held.
    pub fn take_token(&mut self, client: &str) -> Option<String> {
        self.grants
            .iter_mut()
            .find(|g| g.client == client && g.away.is_none())?
            .handout
            .take()
    }

    /// Whether `token` is the one this process handed `client`. Nothing changes: `resume` is the call
    /// that attaches.
    pub fn accepted(&self, client: &str, token: &str) -> bool {
        let want = digest(&self.boot, client, token);
        self.grants
            .iter()
            .any(|g| g.client == client && bool::from(g.hash.ct_eq(&want)))
    }

    /// A client shows the token it was handed: it is attached again, or its panels show again,
    /// without being asked. A token that is not the one this process gave this name is refused.
    pub fn resume(&mut self, client: &str, token: &str, now: Instant) -> Result<Value, String> {
        self.expire(now);
        let want = digest(&self.boot, client, token);
        let Some((attach, present, cwd, model, capacity)) = self
            .grants
            .iter()
            .find(|g| g.client == client && bool::from(g.hash.ct_eq(&want)))
            .map(|g| {
                (
                    g.attach,
                    g.present,
                    g.cwd.clone(),
                    g.model.clone(),
                    g.capacity,
                )
            })
        else {
            return Err(
                "that is not a token this session gave this client, so it is asked again".into(),
            );
        };
        if present && self.present_on {
            self.presenter = Some(client.to_owned());
        }
        if attach && self.attach_on && !self.attachments.iter().any(|a| a.client == client) {
            self.pool
                .with(|p| p.register(client, &cwd, &model, Some(capacity)))?;
            self.attachments.push(Attachment {
                id: format!("att-{}", Ulid::new()),
                client: client.to_owned(),
                requires: Vec::new(),
            });
        }
        Ok(json!({"status": "resumed"}))
    }

    /// The keyboard drops a client: its grant, its attachment and panels, and its connection.
    /// The lines are for the log.
    pub fn revoke(&mut self, client: &str) -> Result<Vec<String>, String> {
        if client.is_empty() {
            return Err("/attach revoke <client>".into());
        }
        self.grants.retain(|g| g.client != client);
        self.pending.take_if(|p| p.client == client);
        let mut notes = self.detach(client);
        if let Some(k) = &self.kick {
            let _ = k.send(client.to_owned());
        }
        notes.push(format!(
            "{client} revoked at the keyboard, its connection is closed and its token is dead"
        ));
        Ok(notes)
    }

    /// This session's token in the chain of sessions that drive each other.
    pub fn lineage(&self) -> &str {
        &self.lineage
    }

    /// `(attachment id, client)` of the session accepted first, while one is attached.
    pub fn attached(&self) -> Option<(&str, &str)> {
        self.attachments
            .first()
            .map(|a| (a.id.as_str(), a.client.as_str()))
    }

    /// Caps the capacity a session may declare.
    pub fn set_capacity_max(&mut self, max: usize) {
        self.capacity_max = max;
    }

    /// Uses `pool` (made with the journey cap) from now on. For a registry with nobody accepted yet.
    pub fn set_pool(&mut self, pool: Arc<crate::attach_pool::Shared>) {
        self.pool = pool;
    }

    pub fn stops(&self) -> &[Stop] {
        &self.stops
    }

    /// A client asks to attach. The answer carries the code the user has to type.
    #[allow(clippy::too_many_arguments)]
    pub fn request_attach(
        &mut self,
        client: &str,
        label: Option<&str>,
        lineage: &[String],
        // the client's process id, its working directory and the model it says it runs on (only a
        // label for routing stops); they are asked for and drawn together
        who: (Option<u32>, Option<&str>, Option<&str>, Option<usize>),
        // what the session declares its stops need; the accept prompt shows it
        requires: &[String],
        // the claim the first "pending" answer gave this client (#492)
        claim: Option<&str>,
        now: Instant,
    ) -> Result<Value, String> {
        if !self.attach_on {
            return Err(
                "attaching is off: this session was not started with --control-attach".into(),
            );
        }
        if lineage.contains(&self.lineage) {
            return Err("would loop: that session is driven by this one".into());
        }
        if lineage.len() >= MAX_LINEAGE {
            return Err(format!("would loop: a session {} levels deep cannot attach (the depth is bounded at {MAX_LINEAGE})", lineage.len()));
        }
        let asked = who.3.unwrap_or(1);
        if asked == 0 {
            return Err("capacity 0 can never take a stop: ask for 1 or more".into());
        }
        self.expire(now);
        if let Some(a) = self.attachments.iter().find(|a| a.client == client) {
            let id = a.id.clone();
            let mut out = json!({"status": "attached", "attachment": id});
            if let Some(token) = self.take_token(client) {
                out["client_token"] = json!(token);
            }
            return Ok(out);
        }
        // Accepted while its connection was closed (#492): it attaches now, with the token, if it is
        // the process that asked. Another one that reuses the name is asked like a stranger.
        if let Some((cwd, model, capacity)) = self
            .grants
            .iter_mut()
            .find(|g| {
                g.client == client
                    && g.attach
                    && g.handout.is_some()
                    && g.away.is_some()
                    && claimed(&g.claim, claim)
            })
            .map(|g| {
                g.away = None;
                (g.cwd.clone(), g.model.clone(), g.capacity)
            })
        {
            self.pool
                .with(|p| p.register(client, &cwd, &model, Some(capacity)))?;
            let id = format!("att-{}", Ulid::new());
            self.attachments.push(Attachment {
                id: id.clone(),
                client: client.to_owned(),
                requires: requires
                    .iter()
                    .take(10)
                    .map(|r| clean(r, 60, false))
                    .collect(),
            });
            let mut out = json!({"status": "attached", "attachment": id});
            if let Some(token) = self.take_token(client) {
                out["client_token"] = json!(token);
            }
            return Ok(out);
        }
        let wants = Wants::Attach {
            label: clean(label.unwrap_or(""), 40, false),
            pid: who.0,
            cwd: clean(who.1.unwrap_or(""), 120, false),
            requires: requires
                .iter()
                .take(10)
                .map(|r| clean(r, 60, false))
                .collect(),
            model: clean(who.2.unwrap_or(""), 40, false),
            capacity: asked.min(self.capacity_max),
            asked,
        };
        if let Some(p) = self.pending.as_mut() {
            // A request its client left is only given back to the claim it was given (#492).
            if p.client != client || (p.left.is_some() && !claimed(&p.claim, claim)) {
                return Err(format!("busy: {} is waiting for the keyboard", p.client));
            }
            if matches!(p.wants, Wants::Attach { .. }) {
                // Back after a closed connection: the same request and code, and a fresh minute. The
                // claim can come back from another process under the name, so the pop-up shows the
                // one that asked last, which is the one an accept attaches.
                if p.left.take().is_some() {
                    p.since = now;
                    p.wants = wants;
                }
                return Ok(json!({
                    "status": "pending",
                    "code": p.code,
                    "expires_in": ACCEPT_WITHIN
                        .saturating_sub(now.saturating_duration_since(p.since))
                        .as_secs()
                }));
            }
        }
        let code = code();
        let (claim, hash) = new_claim();
        self.pending = Some(Pending {
            code: code.clone(),
            client: client.to_owned(),
            since: now,
            left: None,
            claim: hash,
            wants,
        });
        Ok(json!({
            "status": "pending",
            "code": code,
            "claim": claim,
            "expires_in": ACCEPT_WITHIN.as_secs()
        }))
    }

    /// The line the screen shows for the request that waits for the keyboard, if one does.
    pub fn banner(&self) -> Option<String> {
        let p = self.pending.as_ref()?;
        Some(match &p.wants {
            // The code comes first: a long directory would push it off a log row otherwise.
            Wants::Attach { label, pid, cwd, requires, model, capacity, asked } => {
                let mut who = Vec::new();
                if !label.is_empty() {
                    who.push(format!("as {label}"));
                }
                if let Some(pid) = pid {
                    who.push(format!("pid {pid}"));
                    who.push(cwd.clone());
                }
                if !model.is_empty() {
                    who.push(format!("model {model}, declared by the client"));
                }
                if capacity != asked {
                    who.push(format!("capacity {capacity}, asked for {asked}, capped by the config"));
                } else if *capacity != 1 {
                    who.push(format!("capacity {capacity}, stops at once"));
                }
                if !requires.is_empty() {
                    who.push(format!("needs {}", requires.join(", ")));
                }
                let who = if who.is_empty() { String::new() } else { format!(" ({})", who.join(", ")) };
                format!(
                    "{} wants to attach, code {}: type /attach accept {} to allow, /attach deny to refuse{who}",
                    p.client, p.code, p.code
                )
            }
            Wants::Present(_) => format!(
                "{} wants to show a panel, code {}: type /attach accept {} to allow it and later ones, /attach deny to refuse",
                p.client, p.code, p.code
            ),
        })
    }

    /// The keyboard accepts what waits, with its code.
    pub fn accept(&mut self, code: &str, now: Instant) -> Result<Accepted, String> {
        self.expire(now);
        let Some(p) = self
            .pending
            .take_if(|p| p.code.eq_ignore_ascii_case(code.trim()))
        else {
            return Err(if self.pending.is_some() {
                "that is not the code on screen".into()
            } else {
                "nothing is waiting to be accepted".into()
            });
        };
        let token = format!(
            "cl-{}",
            rand::random::<[u8; 32]>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let left = p.left.is_some();
        let (attach, present) = (
            matches!(p.wants, Wants::Attach { .. }),
            matches!(p.wants, Wants::Present(_)),
        );
        let old = self.grants.iter().find(|g| g.client == p.client);
        let old_where = old.map(|g| (g.cwd.clone(), g.model.clone(), g.capacity));
        let old = old.map(|g| (g.attach, g.present));
        // Where and on what it runs is what an attach request said; a panel keeps what it had.
        let (cwd, model, capacity) = match &p.wants {
            Wants::Attach {
                cwd,
                model,
                capacity,
                ..
            } => (cwd.clone(), model.clone(), *capacity),
            Wants::Present(_) => old_where.unwrap_or((String::new(), String::new(), 1)),
        };
        self.grants.retain(|g| g.client != p.client);
        self.grants.push(Grant {
            client: p.client.clone(),
            cwd: cwd.clone(),
            model: model.clone(),
            capacity,
            hash: digest(&self.boot, &p.client, &token),
            attach: attach || old.is_some_and(|o| o.0),
            present: present || old.is_some_and(|o| o.1),
            handout: Some(token),
            claim: p.claim,
            away: left.then_some(now),
        });
        if left {
            // The presenter is set when the claimant is back, not for a closed connection.
            return Ok(Accepted::Left { client: p.client });
        }
        Ok(match p.wants {
            Wants::Attach { requires, .. } => {
                let id = format!("att-{}", Ulid::new());
                self.pool
                    .with(|pool| pool.register(&p.client, &cwd, &model, Some(capacity)))?;
                self.attachments.push(Attachment {
                    id: id.clone(),
                    client: p.client.clone(),
                    requires,
                });
                Accepted::Attached {
                    id,
                    client: p.client,
                }
            }
            Wants::Present(panel) => {
                self.presenter = Some(p.client);
                Accepted::Present(panel)
            }
        })
    }

    /// The keyboard refuses what waits. False when nothing did.
    pub fn deny(&mut self) -> bool {
        self.pending.take().is_some()
    }

    /// Whether the client holds fewer open stops than the capacity it declared (1 when it said none).
    fn has_room(&self, client: &str) -> bool {
        let capacity = self.pool.with(|p| {
            p.sessions()
                .iter()
                .find(|s| s.name == client)
                .map_or(1, |s| s.capacity)
        });
        self.stops
            .iter()
            .filter(|s| s.client == client && s.state.open())
            .count()
            < capacity
    }

    /// Queues one stop for `session` (a client name), or for the first one that has room. A session
    /// holds as many stops at once as the capacity it declared, one when it declared none.
    pub fn dispatch(
        &mut self,
        session: Option<&str>,
        name: &str,
        prompt: &str,
        within: Duration,
        now: Instant,
    ) -> Result<String, String> {
        self.expire(now);
        if self.attachments.is_empty() {
            return Err("no attached session: a session attaches with busfactory_attach and the keyboard accepts it".into());
        }
        let busy = |client: &str| {
            self.stops
                .iter()
                .find(|s| s.client == client && s.state.open())
                .map(|s| s.token.clone())
        };
        let client = match session {
            Some(c) if self.attachments.iter().any(|a| a.client == c) => c.to_owned(),
            Some(c) => return Err(format!("no attached session {}", clean(c, 40, false))),
            None => match self.attachments.iter().find(|a| self.has_room(&a.client)) {
                Some(a) => a.client.clone(),
                None => {
                    let s = busy(&self.attachments[0].client).unwrap_or_default();
                    return Err(format!(
                        "busy: stop {s} is in flight on the attached session"
                    ));
                }
            },
        };
        if !self.has_room(&client) {
            let token = busy(&client).unwrap_or_default();
            return Err(format!(
                "busy: stop {token} is in flight on the attached session"
            ));
        }
        let token = format!("st-{}", Ulid::new());
        self.stops.push(Stop {
            about: None,
            token: token.clone(),
            client,
            name: clean(name, 40, false),
            prompt: prompt.to_owned(),
            state: StopState::Queued,
            summary: String::new(),
            queued: now,
            delivered: None,
            started: None,
            calls: Vec::new(),
            call_count: 0,
            reported: None,
            interrupt: Interrupt::None,
            ended: None,
            deadline: now + within,
        });
        Ok(token)
    }

    pub fn holds(&self, client: &str) -> Result<(), String> {
        match self.attachments.first() {
            _ if self.attachments.iter().any(|a| a.client == client) => Ok(()),
            Some(a) => Err(format!(
                "refused: {} holds this session, not {client}",
                a.client
            )),
            None => {
                Err("not attached: call busfactory_attach and wait for the user to accept".into())
            }
        }
    }

    /// The attached session pulls the next stop, if there is one.
    pub fn next_stop(&mut self, client: &str, now: Instant) -> Result<Value, String> {
        self.holds(client)?;
        self.expire(now);
        let lineage = self.lineage.clone();
        if let Some(s) = self
            .stops
            .iter_mut()
            .find(|s| s.client == client && s.interrupt == Interrupt::Pending)
        {
            s.interrupt = Interrupt::Seen;
            return Ok(
                json!({"stop": null, "interrupt": {"token": s.token, "why": "cancelled at the busfactory keyboard or with its route"}}),
            );
        }
        let Some(s) = self
            .stops
            .iter_mut()
            .find(|s| s.client == client && s.state == StopState::Queued)
        else {
            return Ok(json!({"stop": null}));
        };
        s.state = StopState::Delivered;
        s.delivered = Some(now);
        let secs = s.deadline.saturating_duration_since(now).as_secs();
        let mut stop = json!({
            "token": s.token, "name": s.name, "driver": s.name, "prompt": s.prompt, "deadline_secs": secs, "lineage": [lineage],
        });
        let (token, about) = (s.token.clone(), s.about.clone());
        let status = self.tree(Some(client));
        if let Some(about) = about {
            let lane = status
                .as_array()
                .and_then(|journeys| journeys.iter().find(|r| r["journey"] == about.journey))
                .and_then(|r| r["lanes"].as_array())
                .and_then(|lanes| {
                    lanes.iter().find(|l| {
                        l["sub_drivers"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|x| x["token"] == token))
                    })
                })
                .map_or(0, |l| l["lane"].as_u64().unwrap_or(0));
            stop["journey"] = json!(about.journey);
            stop["route"] = json!(about.route);
            stop["lane"] = json!(lane);
            stop["model"] = json!(self.model_of(client));
        }
        Ok(json!({"stop": stop, "status": status}))
    }

    fn model_of(&self, client: &str) -> String {
        self.pool.with(|p| {
            p.sessions()
                .iter()
                .find(|s| s.name == client)
                .map(|s| s.model.clone())
                .unwrap_or_default()
        })
    }

    pub fn tree(&self, client: Option<&str>) -> Value {
        let mut journeys: Vec<(&About, Vec<&Stop>)> = Vec::new();
        for s in &self.stops {
            let Some(about) = &s.about else { continue };
            match journeys
                .iter_mut()
                .find(|(a, _)| a.journey == about.journey)
            {
                Some((_, stops)) => stops.push(s),
                None => journeys.push((about, vec![s])),
            }
        }
        Value::Array(
            journeys.into_iter()
                .filter_map(|(about, stops)| {
                    let mut sessions: Vec<&str> = Vec::new();
                    for s in &stops {
                        if !sessions.contains(&s.client.as_str()) {
                            sessions.push(&s.client);
                        }
                    }
                    let lanes: Vec<Value> = sessions
                        .iter()
                        .enumerate()
                        .filter(|(_, session)| client.is_none_or(|c| c == **session))
                        .map(|(lane, session)| {
                            let subs: Vec<Value> = stops
                                .iter()
                                .filter(|s| s.client == *session)
                                .map(|s| json!({"token": s.token, "stop": s.name, "driver": s.name, "state": s.state.as_str()}))
                                .collect();
                            json!({"lane": lane, "session": session, "model": self.model_of(session), "sub_drivers": subs})
                        })
                        .collect();
                    (!lanes.is_empty()).then(|| json!({"journey": about.journey, "route": about.route, "lanes": lanes}))
                })
                .collect(),
        )
    }

    pub fn tree_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for journey in self.tree(None).as_array().into_iter().flatten() {
            let lanes = journey["lanes"].as_array().cloned().unwrap_or_default();
            let sessions: Vec<&str> = lanes.iter().filter_map(|l| l["session"].as_str()).collect();
            lines.push(format!(
                "run {} ({}) on {}",
                journey["journey"].as_str().unwrap_or_default(),
                journey["route"].as_str().unwrap_or_default(),
                sessions.join(", ")
            ));
            for lane in &lanes {
                let session = lane["session"].as_str().unwrap_or_default();
                lines.push(format!(
                    "  lane {} {session} ({})",
                    lane["lane"],
                    lane["model"].as_str().unwrap_or_default()
                ));
                for sub in lane["sub_drivers"].as_array().into_iter().flatten() {
                    lines.push(format!(
                        "    driver {} [{}] {session}",
                        sub["stop"].as_str().unwrap_or_default(),
                        sub["state"].as_str().unwrap_or_default()
                    ));
                }
            }
        }
        lines
    }

    /// The attached session answers. `status` is `done`, `declined` or `failed`.
    pub fn stop_result(
        &mut self,
        client: &str,
        token: &str,
        status: &str,
        summary: &str,
        now: Instant,
    ) -> Result<Value, String> {
        self.holds(client)?;
        self.expire(now);
        let state = match status {
            "done" => StopState::Done,
            "declined" => StopState::Declined,
            "failed" => StopState::Failed,
            other => {
                return Err(format!(
                    "status {:?}: want done, declined or failed",
                    clean(other, 20, false)
                ))
            }
        };
        let Some(s) = self
            .stops
            .iter_mut()
            .find(|s| s.token == token && s.client == client)
        else {
            return Err(format!("no stop {}", clean(token, 40, false)));
        };
        if !s.state.open() {
            let why = match s.state {
                StopState::Done | StopState::Declined | StopState::Failed => {
                    "already answered".to_owned()
                }
                other => format!("it is {}", other.as_str()),
            };
            return Err(format!("refused: stop {} {why}", s.token));
        }
        if s.state == StopState::Queued {
            return Err(format!(
                "refused: stop {} was never pulled with next_stop",
                s.token
            ));
        }
        s.state = state;
        s.summary = clean(summary, SUMMARY_MAX, true);
        s.ended = Some(now);
        let out = json!({"token": s.token, "state": s.state.as_str(), "evidence": s.evidence()});
        let journey = s.about.as_ref().map(|a| a.journey.clone());
        if let Some(journey) = journey {
            self.record_for_inspect(&journey);
        }
        Ok(out)
    }

    /// The keyboard cancels the stop in flight. A stop the session already pulled is interrupted
    /// on the pull leg: the session is told on its next `stop_ack`, `stop_tool_call` or
    /// `next_stop`, because nothing here can push to it. A late result is refused either way.
    pub fn cancel(&mut self, now: Instant) -> Result<String, String> {
        let Some(s) = self.stops.iter_mut().find(|s| s.state.open()) else {
            return Err("no stop is in flight".into());
        };
        Ok(Self::interrupt_stop(s, now))
    }

    fn interrupt_stop(s: &mut Stop, now: Instant) -> String {
        let pulled = s.state == StopState::Delivered;
        s.state = StopState::Cancelled;
        s.ended = Some(now);
        if pulled {
            s.interrupt = Interrupt::Pending;
            format!("stop {} cancelled; interrupt queued, the session sees it on its next stop_ack, stop_tool_call or next_stop (it cannot be pushed), and a late result is refused", s.token)
        } else {
            format!(
                "stop {} cancelled before the session pulled it; a late result is refused",
                s.token
            )
        }
    }

    /// The attached session says it has begun the stop it pulled. Once only. A stop that was
    /// cancelled answers with the interrupt (once) instead of an error.
    pub fn stop_ack(&mut self, client: &str, token: &str, now: Instant) -> Result<Value, String> {
        self.holds(client)?;
        self.expire(now);
        let s = self.stop_for_report(client, token)?;
        if let Some(seen) = Self::seen_interrupt(s) {
            return Ok(seen);
        }
        if s.state != StopState::Delivered {
            return Err(format!(
                "refused: stop {} is {}, only a stop that was pulled and is open takes an ack",
                s.token,
                s.state.as_str()
            ));
        }
        if s.started.is_some() {
            return Err(format!(
                "refused: stop {} was already acknowledged",
                s.token
            ));
        }
        s.started = Some(now);
        Ok(json!({"token": s.token, "state": "started"}))
    }

    /// The attached session reports one tool call it made for the stop it holds, by name only (no
    /// arguments, no output). The name is cleaned and capped, the count is capped, and what comes
    /// back is labelled `correlated`: busfactory matched it to the stop by token, it did not see the call.
    pub fn tool_call(
        &mut self,
        client: &str,
        token: &str,
        name: &str,
        now: Instant,
    ) -> Result<Value, String> {
        /// Names a stop keeps (the count goes on), a name's length, and the most calls counted.
        const KEPT: usize = 100;
        const NAME_MAX: usize = 40;
        const COUNT_MAX: u32 = 10_000;
        self.holds(client)?;
        self.expire(now);
        let s = self.stop_for_report(client, token)?;
        if let Some(seen) = Self::seen_interrupt(s) {
            return Ok(seen);
        }
        if s.state != StopState::Delivered {
            return Err(format!("refused: stop {} is {}", s.token, s.state.as_str()));
        }
        if s.call_count >= COUNT_MAX {
            return Err(format!(
                "refused: stop {} already holds {COUNT_MAX} reported calls",
                s.token
            ));
        }
        s.call_count += 1;
        if s.calls.len() < KEPT {
            s.calls.push(clean(name, NAME_MAX, false));
        }
        Ok(json!({"token": s.token, "calls": s.call_count}))
    }

    pub fn report_usage(
        &mut self,
        client: &str,
        token: &str,
        usage: &Reported,
        now: Instant,
    ) -> Result<Value, String> {
        self.holds(client)?;
        self.expire(now);
        let s = self.stop_for_report(client, token)?;
        if !s.state.open() {
            return Err(format!("refused: stop {} is {}", s.token, s.state.as_str()));
        }
        let before = s.reported.take().unwrap_or_default();
        s.reported = Some(Reported {
            input_tokens: usage.input_tokens.or(before.input_tokens),
            output_tokens: usage.output_tokens.or(before.output_tokens),
            model: usage
                .model
                .as_deref()
                .map(|m| clean(m, 80, false))
                .filter(|m| !m.is_empty())
                .or(before.model),
        });
        Ok(json!({"token": s.token, "usage": "recorded"}))
    }

    fn stop_for_report(&mut self, client: &str, token: &str) -> Result<&mut Stop, String> {
        self.stops
            .iter_mut()
            .find(|s| s.token == token && s.client == client)
            .ok_or_else(|| format!("no stop {}", clean(token, 40, false)))
    }

    /// The interrupt, shown once, to a session that reports on a stop that was cancelled.
    fn seen_interrupt(s: &mut Stop) -> Option<Value> {
        match s.interrupt {
            Interrupt::Pending => {
                s.interrupt = Interrupt::Seen;
                Some(
                    json!({"token": s.token, "interrupt": true, "why": "cancelled at the busfactory keyboard or with its route; stop work on this stop"}),
                )
            }
            _ => None,
        }
    }

    /// Ends what ran out of time. The notes are rows for the log.
    pub fn expire(&mut self, now: Instant) -> Vec<String> {
        // How long what a client left behind is kept after its connection closed (#492), so a client
        // that makes one call per process can come back: an unanswered request, and an accepted grant
        // whose token nobody collected.
        const LEFT_GRACE: Duration = Duration::from_secs(120);
        let mut notes = Vec::new();
        if self.pending.as_ref().is_some_and(|p| match p.left {
            Some(left) => now.saturating_duration_since(left) > LEFT_GRACE,
            None => now.saturating_duration_since(p.since) > ACCEPT_WITHIN,
        }) {
            if let Some(p) = self.pending.take() {
                notes.push(format!(
                    "{} request timed out waiting for the keyboard; nothing changed",
                    p.client
                ));
            }
        }
        // An accepted grant whose token nobody collected (#492): the client is asked again.
        self.grants.retain(|g| {
            let stale = g.handout.is_some()
                && g.away
                    .is_some_and(|away| now.saturating_duration_since(away) > LEFT_GRACE);
            if stale {
                notes.push(format!(
                    "{} was accepted but nobody collected it within two minutes; it is asked again",
                    g.client
                ));
            }
            !stale
        });
        for s in self
            .stops
            .iter_mut()
            .filter(|s| s.state.open() && now > s.deadline)
        {
            s.state = StopState::TimedOut;
            s.ended = Some(now);
            notes.push(format!("stop {} timed_out", s.token));
        }
        notes
    }

    /// The client's connection closed. A request of its that still waits, and a token of its that
    /// nobody collected, are kept for two minutes (#492), for the process that holds the claim;
    /// the pop-up says it left. [`Attachments::detach`] does not touch either.
    pub fn client_left(&mut self, client: &str, now: Instant) {
        if let Some(p) = self.pending.as_mut().filter(|p| p.client == client) {
            p.left.get_or_insert(now);
        }
        for g in self
            .grants
            .iter_mut()
            .filter(|g| g.client == client && g.handout.is_some())
        {
            g.away.get_or_insert(now);
        }
    }

    /// The client is gone: the attachment ends and its open stops are unavailable.
    pub fn detach(&mut self, client: &str) -> Vec<String> {
        let mut notes = Vec::new();
        if self.presenter.as_deref() == Some(client) {
            self.presenter = None;
        }
        if self.attachments.iter().any(|a| a.client == client) {
            self.attachments.retain(|a| a.client != client);
            // Its stops in the pool go back in the queue once, for another session.
            notes.extend(self.pool.with(|p| p.drop_session(client)));
            // An interrupt the client never saw dies with it: the next client must not get it.
            for s in self
                .stops
                .iter_mut()
                .filter(|s| s.client == client && s.interrupt == Interrupt::Pending)
            {
                s.interrupt = Interrupt::Seen;
            }
            for s in self
                .stops
                .iter_mut()
                .filter(|s| s.client == client && s.state.open())
            {
                s.state = StopState::Unavailable;
                notes.push(format!(
                    "stop {} unavailable: the attached session went away",
                    s.token
                ));
            }
            notes.push(format!("{client} detached"));
        }
        notes
    }

    /// The stop this client holds, if any: while it does, the client may not start more work.
    pub fn in_flight(&self, client: &str) -> Option<&Stop> {
        self.attachments.iter().find(|a| a.client == client)?;
        self.stops
            .iter()
            .find(|s| s.client == client && s.state.open())
    }

    /// A client asks for a panel. The first one of a client waits for the keyboard.
    #[allow(clippy::too_many_arguments)]
    pub fn present(
        &mut self,
        client: &str,
        title: &str,
        message: &str,
        columns: &[String],
        rows: &[Vec<String>],
        claim: Option<&str>,
        now: Instant,
    ) -> Result<Shown, String> {
        if !self.present_on {
            return Err(
                "panels are off: this session was not started with --control-present".into(),
            );
        }
        self.expire(now);
        let panel = Presented {
            client: client.to_owned(),
            title: clean(title, TITLE_MAX, false),
            message: clean(message, MESSAGE_MAX, true),
            columns: columns
                .iter()
                .take(COLS_MAX)
                .map(|c| clean(c, CELL_MAX, false))
                .collect(),
            rows: rows
                .iter()
                .take(ROWS_MAX)
                .map(|r| {
                    r.iter()
                        .take(COLS_MAX)
                        .map(|c| clean(c, CELL_MAX, false))
                        .collect()
                })
                .collect(),
        };
        if self.presenter.as_deref() == Some(client) {
            return Ok(Shown::Now(panel));
        }
        // Accepted while its connection was closed (#492): the panel shows now, and the token is
        // handed, to the process that asked.
        if let Some(g) = self.grants.iter_mut().find(|g| {
            g.client == client
                && g.present
                && g.handout.is_some()
                && g.away.is_some()
                && claimed(&g.claim, claim)
        }) {
            g.away = None;
            self.presenter = Some(client.to_owned());
            return Ok(Shown::Now(panel));
        }
        if let Some(p) = self.pending.as_mut() {
            if p.client != client
                || !matches!(p.wants, Wants::Present(_))
                || p.left.is_none()
                || !claimed(&p.claim, claim)
            {
                return Err(format!("busy: {} is waiting for the keyboard", p.client));
            }
            // Back after a closed connection (#492): the same request and code, and a fresh minute.
            (p.left, p.since) = (None, now);
            return Ok(Shown::Pending {
                code: p.code.clone(),
                claim: None,
            });
        }
        let code = code();
        let (claim, hash) = new_claim();
        self.pending = Some(Pending {
            code: code.clone(),
            client: client.to_owned(),
            since: now,
            left: None,
            claim: hash,
            wants: Wants::Present(panel),
        });
        Ok(Shown::Pending {
            code,
            claim: Some(claim),
        })
    }

    /// The attached stops of routes, oldest first: where each stands and which session holds it.
    pub fn queue(&self) -> Value {
        let rows = self.pool.with(|p| p.rows());
        Value::Array(
            rows.iter()
                .map(|r| json!({"stop": r.stop, "state": format!("{:?}", r.state).to_lowercase(), "session": r.session, "attempts": r.attempts}))
                .collect(),
        )
    }

    /// What `/attach status` and the status line say.
    pub fn status(&self) -> Value {
        json!({
            "lineage": self.lineage,
            "attached": self.attached().map(|(id, client)| json!({"id": id, "client": client})),
            "requires": self.attachments.first().map(|a| &a.requires),
            "sessions": self.attachments.iter().map(|a| json!({"id": a.id, "client": a.client})).collect::<Vec<_>>(),
            "queue": self.queue(),
            "tree": self.tree(None),
            // The pool's view of the same sessions: where each one works, on what model, and how many stops it takes.
            "pool": self.pool.with(|p| p.sessions().iter().map(|s| json!({"name": s.name, "cwd": s.cwd, "model": s.model, "capacity": s.capacity})).collect::<Vec<_>>()),
            "waiting": self.pending.as_ref().map(|p| p.client.as_str()),
            "stops": self.stops.iter().rev().take(5).map(Stop::row).collect::<Vec<_>>(),
        })
    }
}
