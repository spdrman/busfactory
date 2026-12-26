//! Delegation (01 section 4): the limits, `@driver-<name>`, and the runtime half of the
//! orchestrator that the `assign_driver` tool and the effects executor share.
//!
//! The graph decides what may start (`model:orchestrator:runnable`, fed by `Limits`). This side
//! knows which shifts are live, so it can start one, cancel one, answer a foreground `assign_driver`
//! when its child ends, and hand a background result to the parent's mailbox.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use busfactory_graph::{Graph, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::config;
use crate::driver::{roster, DriverDef, Isolation, Role, Scope};
use crate::effects::SpawnSpec;
use crate::error::BusfactoryError;
use crate::ids::{AccountName, DriverName, ModelId, ShiftId};
use crate::msg::{Command, ModelTarget, Msg};
use crate::run::{
    result, ModelSwitch, ShiftConfig, ShiftDeps, ShiftError, ShiftErrorKind, ShiftMail,
    ShiftResult, ShiftStatus, Start,
};
use crate::state::store::Store;
use crate::state::value::{as_i64, get, map, n};
use crate::state::{ORCH_COUNTS, SHIFTS_ORDER};

/// The limits of 01 section 4.4. They reach the graph as `model:limits` and the `assign_driver` tool
/// as the check it makes before it asks for a shift.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Limits {
    /// Nesting depth below the lead.
    pub max_spawn_depth: u8,
    pub max_concurrent_shifts: u32,
    /// Slots an account has unless `per_account` names it (`rate.max_concurrent`).
    pub max_per_account: u32,
    pub max_shifts_per_session: u32,
    pub per_account: BTreeMap<String, u32>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_spawn_depth: 3,
            max_concurrent_shifts: 8,
            max_per_account: 4,
            max_shifts_per_session: 500,
            per_account: BTreeMap::new(),
        }
    }
}

impl Limits {
    /// `[limits]` from config, then `BUSFACTORY_MAX_SPAWN_DEPTH` and `BUSFACTORY_MAX_CONCURRENT_SHIFTS` on
    /// top (06 section 7). `env` reads a variable. Each account's `rate.max_concurrent` is its
    /// slot count.
    pub fn resolve(
        cfg: &config::Config,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, BusfactoryError> {
        let number = |name: &str| -> Result<Option<u32>, BusfactoryError> {
            match env(name) {
                None => Ok(None),
                Some(v) => v.trim().parse().map(Some).map_err(|_| {
                    BusfactoryError::Usage(format!("{name}: want a whole number, got {v:?}"))
                }),
            }
        };
        let depth = number("BUSFACTORY_MAX_SPAWN_DEPTH")?;
        let l = &cfg.limits;
        Ok(Self {
            max_spawn_depth: depth.map_or(l.max_spawn_depth, |d| d.min(255) as u8),
            max_concurrent_shifts: number("BUSFACTORY_MAX_CONCURRENT_SHIFTS")?
                .unwrap_or(l.max_concurrent_shifts),
            max_per_account: Self::default().max_per_account,
            max_shifts_per_session: l.max_shifts_per_session,
            per_account: cfg
                .accounts
                .iter()
                .map(|a| (a.name.clone(), a.rate.max_concurrent))
                .collect(),
        })
    }

    /// The value of `model:limits`.
    pub fn to_value(&self) -> Value {
        let per_account = Value::Map(Arc::new(
            self.per_account
                .iter()
                .map(|(k, v)| (k.as_str().into(), n(*v)))
                .collect(),
        ));
        map([
            ("max_spawn_depth", n(self.max_spawn_depth)),
            ("max_concurrent_shifts", n(self.max_concurrent_shifts)),
            ("max_per_account", n(self.max_per_account)),
            ("max_shifts_per_session", n(self.max_shifts_per_session)),
            ("per_account", per_account),
        ])
    }
}

/// `@driver-<name> <rest>` at the start of a prompt: the name and the rest. `None` when the prompt
/// does not start with a mention, or the name is not a valid driver name.
pub fn parse_mention(text: &str) -> Option<(DriverName, &str)> {
    let body = text.trim_start().strip_prefix("@driver-")?;
    let (name, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
    Some((name.parse().ok()?, rest.trim_start()))
}

/// Every driver a prompt names with `@driver-<name>`, and the text each is given. One mention at the
/// start is `parse_mention`: the name and the rest. Two or more mentions anywhere (`Use
/// @driver-docs and @driver-review on this`) give each named driver the whole prompt, since no
/// single piece of it belongs to one of them. The same name twice is one delegate (#390).
pub fn parse_mentions(text: &str) -> Vec<(DriverName, &str)> {
    let mut names: Vec<DriverName> = Vec::new();
    for word in text.split_whitespace() {
        let word = word.trim_end_matches(|c: char| c.is_ascii_punctuation() && c != '-');
        if let Some(name) = word
            .strip_prefix("@driver-")
            .and_then(|n| n.parse::<DriverName>().ok())
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    if names.len() < 2 {
        return parse_mention(text).into_iter().collect();
    }
    names.into_iter().map(|n| (n, text.trim())).collect()
}

/// What an `assign_driver` call may name: the drivers, and the text that goes in its description.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Roster {
    /// Delegatable drivers, and whether the definition forces them into the background.
    pub drivers: Vec<(DriverName, bool)>,
    /// One `- name: description` line per non-built-in definition (01 section 1.5).
    pub text: String,
    /// The built-in drivers with the first line of their description.
    pub builtins: Vec<(DriverName, String)>,
    /// Drivers whose definition says `isolation: worktree`.
    pub isolated: Vec<DriverName>,
}

impl Roster {
    pub fn of<'a>(defs: impl IntoIterator<Item = &'a DriverDef> + Clone) -> Self {
        let drivers = || defs.clone().into_iter().filter(|d| d.role == Role::Driver);
        Self {
            drivers: drivers().map(|d| (d.name.clone(), d.background)).collect(),
            text: roster::text(defs.clone()),
            builtins: drivers()
                .filter(|d| d.source.scope == Scope::Builtin)
                .map(|d| {
                    (
                        d.name.clone(),
                        d.description
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .to_owned(),
                    )
                })
                .collect(),
            isolated: drivers()
                .filter(|d| d.isolation == Isolation::Worktree)
                .map(|d| d.name.clone())
                .collect(),
        }
    }

    pub fn forces_background(&self, driver: &DriverName) -> bool {
        self.drivers.iter().any(|(a, bg)| a == driver && *bg)
    }
}

/// How a foreground wait ended.
#[derive(Debug)]
pub enum Waited {
    Done(Box<ShiftResult>),
    /// `Ctrl+b`: the result will arrive in the parent's mailbox instead.
    Detached,
}

/// Builds what a queued shift needs to start. The binary implements it with the real accounts,
/// tools and hooks; a test implements it with fakes.
pub trait Launcher: Send + Sync {
    /// `tx` is where the shift reports; it takes the place of `ShiftDeps::tx` so the orchestrator
    /// sees the shift end. `Err` is why the shift cannot start.
    fn launch(
        &self,
        spec: &SpawnSpec,
        prompt: String,
        tx: mpsc::Sender<Msg>,
    ) -> Result<(ShiftConfig, ShiftDeps), String>;

    /// `/model`: the provider, credential, model and account for `model` on `target`, picked
    /// the way a launch picks them. `target` is a seat or a shift (the lead arrives as its shift
    /// id). A seat is switched here as well, and `Ok(None)` means it is now off. `Err` is why
    /// nothing changed.
    fn switch_model(
        &self,
        _target: &ModelTarget,
        _model: &str,
    ) -> Result<Option<ModelSwitch>, String> {
        Err("this session cannot change models".into())
    }
}

#[derive(Default)]
struct Tally {
    active: u32,
    queued: u32,
    total: u32,
}

struct Live {
    mailbox: mpsc::Sender<ShiftMail>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct Inner {
    roster: Roster,
    tally: Tally,
    /// Runs a tool asked for that the graph has not shown yet.
    pending: HashSet<ShiftId>,
    live: HashMap<ShiftId, Live>,
    waiting: HashMap<ShiftId, oneshot::Sender<Waited>>,
    parent_of: HashMap<ShiftId, ShiftId>,
    /// Every shift the graph has shown, oldest first, with its driver: what `resume_shift` and
    /// `send_message` look names and ids up in.
    known: Vec<(ShiftId, DriverName)>,
}

pub struct Orchestrator {
    pub live: std::sync::OnceLock<Arc<crate::live::Journeys>>,
    limits: Limits,
    tx: mpsc::Sender<Msg>,
    inner: Mutex<Inner>,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Orchestrator {
    pub fn new(limits: Limits, tx: mpsc::Sender<Msg>) -> Arc<Self> {
        Arc::new(Self {
            live: std::sync::OnceLock::new(),
            limits,
            tx,
            inner: Mutex::new(Inner::default()),
        })
    }

    pub(crate) fn clis(&self) -> u32 {
        self.live.get().map_or(0, |j| j.clis() as u32)
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The drivers `assign_driver` offers, from the current definitions.
    pub fn set_roster(&self, roster: Roster) {
        lock(&self.inner).roster = roster;
    }

    pub fn roster(&self) -> Roster {
        lock(&self.inner).roster.clone()
    }

    /// Takes a shift that something else started (the lead), so children can reach its mailbox and
    /// it counts as a live parent.
    pub fn adopt(
        &self,
        shift: ShiftId,
        mailbox: mpsc::Sender<ShiftMail>,
        cancel: CancellationToken,
    ) {
        lock(&self.inner)
            .live
            .insert(shift, Live { mailbox, cancel });
    }

    /// A live shift's mailbox, for a permission answer or a message.
    pub fn mailbox(&self, shift: ShiftId) -> Option<mpsc::Sender<ShiftMail>> {
        lock(&self.inner)
            .live
            .get(&shift)
            .map(|l| l.mailbox.clone())
    }

    /// The shift a tool names: an id, or a driver name (the latest shift of that driver). `Err` is
    /// what the tool says back.
    pub fn resolve(&self, key: &str) -> Result<ShiftId, String> {
        let g = lock(&self.inner);
        if let Ok(id) = key.parse::<ShiftId>() {
            return match g.known.iter().any(|(r, _)| *r == id) || g.live.contains_key(&id) {
                true => Ok(id),
                false => Err(format!("no shift {key} in this session")),
            };
        }
        g.known
            .iter()
            .rev()
            .find(|(_, a)| a.as_str() == key)
            .map(|(r, _)| *r)
            .ok_or_else(|| format!("no shift of a driver named {key} in this session"))
    }

    /// The session's first shift, the lead, while it is going.
    pub fn lead(&self) -> Option<ShiftId> {
        let g = lock(&self.inner);
        g.known
            .first()
            .map(|(r, _)| *r)
            .filter(|r| g.live.contains_key(r))
    }

    /// Whether `run` is going (it holds a mailbox).
    pub fn is_live(&self, shift: ShiftId) -> bool {
        lock(&self.inner).live.contains_key(&shift)
    }

    /// `send_message` (01 section 5.4): queues `text` for a shift that is still going, which reads
    /// it at its next turn. `Err` is what the tool says back.
    pub fn message(&self, shift: ShiftId, text: String) -> Result<(), String> {
        match self.mailbox(shift) {
            None => Err(format!(
                "shift {shift} has finished; use resume_shift to continue it"
            )),
            Some(m) => m
                .try_send(ShiftMail::UserMessage(text))
                .map_err(|_| format!("shift {shift} cannot take another message right now")),
        }
    }

    /// Refreshes the counts the limit check reads from the graph, and forgets the requests the
    /// graph now shows.
    pub fn observe(&self, graph: &dyn Graph) {
        let count = |k: &str| {
            graph
                .read_key(ORCH_COUNTS)
                .and_then(|c| get(c, k))
                .and_then(as_i64)
                .unwrap_or(0) as u32
        };
        let (running, queued, done, failed) = (
            count("running"),
            count("queued"),
            count("done"),
            count("failed"),
        );
        if let Some(journeys) = self.live.get() {
            journeys
                .other_shifts
                .store(running as usize, std::sync::atomic::Ordering::Relaxed);
        }
        let mut g = lock(&self.inner);
        g.tally = Tally {
            active: running,
            queued,
            total: running + queued + done + failed,
        };
        if let Some(Value::List(order)) = graph.read_key(SHIFTS_ORDER) {
            // Runs are only ever added to the end, and a driver never changes.
            for id in order.iter().skip(g.known.len()) {
                let shift = crate::state::value::as_str(id).and_then(|i| i.parse::<ShiftId>().ok());
                let driver = shift
                    .and_then(|r| graph.read_key(&crate::state::shift_key(r, "meta")))
                    .and_then(|m| get(m, "driver"))
                    .and_then(crate::state::value::as_str)
                    .and_then(|a| a.parse::<DriverName>().ok());
                if let (Some(shift), Some(driver)) = (shift, driver) {
                    g.known.push((shift, driver));
                } else {
                    break;
                }
            }
        }
        if !g.pending.is_empty() {
            if let Some(Value::List(order)) = graph.read_key(SHIFTS_ORDER) {
                for id in order.iter() {
                    if let Some(id) = crate::state::value::as_str(id).and_then(|i| i.parse().ok()) {
                        g.pending.remove(&id);
                    }
                }
            }
        }
    }

    /// The check an `assign_driver` call makes (01 section 4.4): `Err` is the text of the tool result's
    /// `error`. On success the shift has an id, and a foreground call has the receiver its result
    /// will arrive on. Account slots are not checked here: the account is only known when the
    /// shift starts, so a shift that finds its account full waits in the queue.
    pub fn reserve(
        &self,
        parent: ShiftId,
        background: bool,
    ) -> Result<(ShiftId, Option<oneshot::Receiver<Waited>>), String> {
        self.reserve_as(parent, background, None)
    }

    /// `reserve`, for a shift that exists already when `again` names it (`resume_shift`): it is not
    /// a new shift for the session's count, and the graph already shows it.
    pub fn reserve_as(
        &self,
        parent: ShiftId,
        background: bool,
        again: Option<ShiftId>,
    ) -> Result<(ShiftId, Option<oneshot::Receiver<Waited>>), String> {
        let l = &self.limits;
        let clis = self.clis();
        let mut g = lock(&self.inner);
        let pending = g.pending.len() as u32;
        if g.tally.active + g.tally.queued + pending + clis >= l.max_concurrent_shifts {
            return Err(format!(
                "concurrent shift limit reached ({})",
                l.max_concurrent_shifts
            ));
        }
        if again.is_none() && g.tally.total + pending >= l.max_shifts_per_session {
            return Err(format!(
                "session shift limit reached ({})",
                l.max_shifts_per_session
            ));
        }
        let id = again.unwrap_or_default();
        if again.is_none() {
            g.pending.insert(id);
        }
        g.parent_of.insert(id, parent);
        let rx = (!background).then(|| {
            let (tx, rx) = oneshot::channel();
            g.waiting.insert(id, tx);
            rx
        });
        Ok((id, rx))
    }

    /// `Ctrl+b`: the foreground wait on `run` ends now and its result goes to the parent's
    /// mailbox when the shift does. No-op when nobody waits.
    pub fn detach(&self, shift: ShiftId) {
        if let Some(w) = lock(&self.inner).waiting.remove(&shift) {
            let _ = w.send(Waited::Detached);
        }
    }

    /// `/model`: asks `launcher` to pick `model` for `target`, hands a shift its new model through
    /// its mailbox (it applies from the next request), and answers the reducer with
    /// `Msg::ModelSwitched` either way.
    pub fn switch_model(
        &self,
        launcher: &Arc<dyn Launcher>,
        id: u64,
        target: ModelTarget,
        model: &str,
    ) {
        let to = (|| {
            let shift = match target {
                ModelTarget::Lead => Some(self.lead().ok_or("no lead is running yet")?),
                ModelTarget::Run(shift) => Some(shift),
                ModelTarget::Instructor | ModelTarget::Navigator => None,
            };
            let picked = launcher.switch_model(&shift.map_or(target, ModelTarget::Run), model)?;
            let Some(shift) = shift else {
                return Ok(picked.map(|p| (p.model, p.account)));
            };
            let picked = picked.ok_or("a shift cannot be turned off")?;
            let mailbox = self
                .mailbox(shift)
                .ok_or_else(|| format!("shift {shift} is not running"))?;
            let (m, a): (ModelId, AccountName) = (picked.model.clone(), picked.account.clone());
            mailbox
                .try_send(ShiftMail::Model(picked))
                .map_err(|_| format!("shift {shift} did not take the switch"))?;
            Ok(Some((m, a)))
        })();
        self.send_later(Msg::ModelSwitched { id, target, to });
    }

    /// `/compact`: the shift compacts at its next turn boundary.
    pub fn compact(&self, shift: ShiftId) {
        if let Some(m) = self.mailbox(shift) {
            let _ = m.try_send(ShiftMail::Compact);
        }
    }

    pub fn cancel(&self, shift: ShiftId) {
        if let Some(l) = lock(&self.inner).live.get(&shift) {
            l.cancel.cancel();
        }
    }

    /// Cancels every live shift (shutdown).
    pub fn cancel_all(&self) {
        for l in lock(&self.inner).live.values() {
            l.cancel.cancel();
        }
    }

    /// A shift ended: the foreground waiter gets it, else the parent's mailbox does (wrapped, 01
    /// section 5.3).
    pub fn finished(&self, r: &ShiftResult) {
        let mut g = lock(&self.inner);
        g.live.remove(&r.shift_id);
        let parent = g.parent_of.remove(&r.shift_id);
        if let Some(w) = g.waiting.remove(&r.shift_id) {
            let _ = w.send(Waited::Done(Box::new(r.clone())));
            return;
        }
        let mailbox = parent
            .and_then(|p| g.live.get(&p))
            .map(|l| l.mailbox.clone());
        drop(g);
        if let Some(m) = mailbox {
            let _ = m.try_send(ShiftMail::ChildFinished(result::wrap(r)));
        }
    }

    /// Starts a queued shift. Idempotent by id: a shift that is live is left alone. A shift whose parent
    /// is not live is cancelled instead of started. A fork first asks its parent for the
    /// conversation it starts from, so it is on its way once the parent reaches a turn boundary.
    pub fn start(self: &Arc<Self>, launcher: &Arc<dyn Launcher>, store: &Store, spec: SpawnSpec) {
        let (parent_gone, parent_mail) = {
            let g = lock(&self.inner);
            if g.live.contains_key(&spec.shift) {
                return;
            }
            let parent = spec.parent.and_then(|p| g.live.get(&p));
            (
                spec.parent.is_some() && parent.is_none(),
                parent.map(|l| l.mailbox.clone()),
            )
        };
        if parent_gone {
            self.send_later(Msg::Command(Command::Cancel { shift: spec.shift }));
            return;
        }
        let prompt = match &spec.prompt {
            Value::Str(t) => t.to_string(),
            Value::Handle(h) => store.text(h).map(|t| t.to_string()).unwrap_or_default(),
            _ => String::new(),
        };
        let start = if spec.resume {
            Start::Resume
        } else {
            Start::New
        };
        if !spec.fork {
            return self.launch(launcher, &spec, prompt, start);
        }
        let (reply, seed) = oneshot::channel();
        let asked = parent_mail.is_some_and(|m| m.try_send(ShiftMail::Fork { reply }).is_ok());
        if !asked {
            return self.refuse(&spec, "the shift to fork from cannot be reached".into());
        }
        let (me, launcher) = (self.clone(), launcher.clone());
        tokio::spawn(async move {
            match seed.await {
                Ok(mut conv) => {
                    conv.push_user_text(prompt.clone());
                    me.launch(&launcher, &spec, prompt, Start::Fork(Box::new(conv)));
                }
                Err(_) => me.refuse(&spec, "the shift to fork from ended first".into()),
            }
        });
    }

    fn launch(
        self: &Arc<Self>,
        launcher: &Arc<dyn Launcher>,
        spec: &SpawnSpec,
        prompt: String,
        start: Start,
    ) {
        let (tap, mut seen) = mpsc::channel(crate::app::MSG_CAPACITY);
        let (mut cfg, deps): (ShiftConfig, ShiftDeps) = match launcher.launch(spec, prompt, tap) {
            Ok(built) => built,
            Err(why) => return self.refuse(spec, why),
        };
        cfg.start = start;
        let handle = crate::run::spawn(cfg, deps);
        {
            let mut g = lock(&self.inner);
            g.live.insert(
                spec.shift,
                Live {
                    mailbox: handle.mailbox,
                    cancel: handle.cancel,
                },
            );
            if let Some(p) = spec.parent {
                g.parent_of.insert(spec.shift, p);
            }
        }
        // Everything the shift says goes on to the loop; its end is also told to the orchestrator,
        // after the loop has it.
        let (me, out) = (self.clone(), self.tx.clone());
        tokio::spawn(async move {
            while let Some(msg) = seen.recv().await {
                let ended = match &msg {
                    Msg::ShiftFinished { result, .. } => Some(result.clone()),
                    _ => None,
                };
                if out.send(msg).await.is_err() {
                    break;
                }
                if let Some(result) = ended {
                    me.finished(&result);
                }
            }
        });
    }

    /// A queued run that could not be built ends `Failed`, which also answers a foreground wait.
    fn refuse(&self, spec: &SpawnSpec, why: String) {
        let error = ShiftError {
            kind: ShiftErrorKind::Internal,
            message: format!("could not start {}: {why}", spec.driver),
            retryable: false,
        };
        self.send_later(Msg::ShiftFailed {
            shift: spec.shift,
            error: error.clone(),
        });
        self.finished(&ShiftResult {
            shift_id: spec.shift,
            driver: spec.driver.clone(),
            status: ShiftStatus::Failed,
            turns: 0,
            usage: Default::default(),
            summary: error.message.clone(),
            summary_file: None,
            duration: Default::default(),
            error: Some(error),
            worktree: None,
            verified: false,
        });
    }

    /// The session's channel, for a task that has to hand one to a tool.
    pub fn sender(&self) -> mpsc::Sender<Msg> {
        self.tx.clone()
    }

    /// Puts `msg` on the session's channel from outside the loop (a task that has something to say).
    pub fn send_later(&self, msg: Msg) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(msg).await;
        });
    }
}
