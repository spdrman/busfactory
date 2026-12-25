//! A pool of attached sessions (#479, J8).
//!
//! Every attached session registers with a name, a working directory, a model and a capacity (1 when
//! nobody says). The route scheduler hands each `attached` stop to a free session that matches the stop's
//! `attach_to`, stops beyond what the sessions can hold wait in a queue, and a session that drops
//! mid-stop has its stop retried on another session exactly once. The journey cap (`max_running`)
//! counts attached stops like any other. Time and IO are not touched here: the caller asks for
//! assignments and reports how stops ended.

use std::sync::{Mutex, PoisonError};

use globset::Glob;
use tokio::sync::Notify;

use crate::route::Route;

/// How many times a stop may be handed out: the first try and one retry after its session dropped.
const MAX_ATTEMPTS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Queued,
    Running,
    Done,
    Failed,
}

/// One attached session in the pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    pub cwd: String,
    pub model: String,
    pub capacity: usize,
}

/// One line of the journey screen's queue: the stop, where it stands and which session holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub slot: u64,
    pub stop: String,
    pub state: State,
    pub session: Option<String>,
    pub attempts: u32,
}

pub struct Pool {
    max_running: usize,
    sessions: Vec<Session>,
    rows: Vec<(Row, Option<String>)>,
    /// The last slot handed out: slots never repeat, whatever `prune` has dropped.
    next: u64,
}

/// The pool as the session's registry and the route's stops share it: the registry registers and
/// drops sessions, a stop submits itself and waits to be placed. Every change wakes the waiters.
pub struct Shared {
    pool: Mutex<Pool>,
    changed: Notify,
}

impl Shared {
    pub fn new(max_running: usize) -> Self {
        Self {
            pool: Mutex::new(Pool::new(max_running)),
            changed: Notify::new(),
        }
    }

    /// Runs `f` on the pool, then wakes everything waiting in `placed`.
    pub fn with<R>(&self, f: impl FnOnce(&mut Pool) -> R) -> R {
        let out = f(&mut self.pool.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_waiters();
        out
    }

    /// Waits until the stop's slot is running on a session (`Some(name)`), or can never be: it
    /// failed, or no registered session matches it any more (`None`).
    pub async fn placed(&self, slot: u64) -> Option<String> {
        loop {
            let woken = self.changed.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let (row, stuck, placed) = {
                let mut p = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
                let placed = p.assign();
                // Queued and nobody registered matches it: waiting longer cannot help.
                let stuck = p
                    .rows
                    .iter()
                    .find(|(r, _)| r.slot == slot && r.state == State::Queued)
                    .is_some_and(|(_, pattern)| {
                        !p.sessions.iter().any(|s| fits(pattern.as_deref(), s))
                    });
                (
                    p.rows().into_iter().find(|r| r.slot == slot),
                    stuck,
                    !placed.is_empty(),
                )
            };
            if placed {
                self.changed.notify_waiters();
            }
            match row {
                Some(Row {
                    state: State::Running,
                    session,
                    ..
                }) => return session,
                Some(Row {
                    state: State::Queued,
                    ..
                }) if !stuck => woken.await,
                _ => return None,
            }
        }
    }
}

/// Whether `attach_to` is usable: `model:<name>` or a glob over session names.
pub fn check_attach_to(pattern: &str) -> Result<(), String> {
    match pattern.strip_prefix("model:") {
        Some("") => Err("attach_to: model: needs a model name".into()),
        Some(_) => Ok(()),
        None => Glob::new(pattern)
            .map(|_| ())
            .map_err(|e| format!("attach_to: {pattern:?} is not a valid pattern: {e}")),
    }
}

fn fits(pattern: Option<&str>, s: &Session) -> bool {
    match pattern {
        None => true,
        Some(p) => match p.strip_prefix("model:") {
            Some(model) => s.model == model,
            None => Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(&s.name)),
        },
    }
}

impl Pool {
    /// `max_running` is the journey cap: at most that many attached stops run at once.
    pub fn new(max_running: usize) -> Self {
        Self {
            max_running,
            sessions: Vec::new(),
            rows: Vec::new(),
            next: 0,
        }
    }

    pub fn register(
        &mut self,
        name: &str,
        cwd: &str,
        model: &str,
        capacity: Option<usize>,
    ) -> Result<(), String> {
        let capacity = capacity.unwrap_or(1);
        if capacity == 0 {
            return Err(format!("{name}: capacity 0 can never take a stop"));
        }
        if self.sessions.iter().any(|s| s.name == name) {
            return Err(format!("{name} is already registered"));
        }
        self.sessions.push(Session {
            name: name.to_owned(),
            cwd: cwd.to_owned(),
            model: model.to_owned(),
            capacity,
        });
        Ok(())
    }

    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }

    /// Queues a stop. Returns its slot.
    pub fn submit(&mut self, stop: &str, attach_to: Option<&str>) -> Result<u64, String> {
        if let Some(p) = attach_to {
            check_attach_to(p)?;
        }
        self.next += 1;
        let slot = self.next;
        self.rows.push((
            Row {
                slot,
                stop: stop.to_owned(),
                state: State::Queued,
                session: None,
                attempts: 0,
            },
            attach_to.map(str::to_owned),
        ));
        Ok(slot)
    }

    fn load(&self, session: &str) -> usize {
        self.rows
            .iter()
            .filter(|(r, _)| r.state == State::Running && r.session.as_deref() == Some(session))
            .count()
    }

    /// Hands queued stops to free matching sessions, oldest first, up to the journey cap. A stop nobody
    /// matches stays queued. Returns the (slot, session) pairs that were just handed out.
    pub fn assign(&mut self) -> Vec<(u64, String)> {
        let mut placed = Vec::new();
        for i in 0..self.rows.len() {
            let running = self
                .rows
                .iter()
                .filter(|(r, _)| r.state == State::Running)
                .count();
            if running >= self.max_running {
                break;
            }
            if self.rows[i].0.state != State::Queued {
                continue;
            }
            let pattern = self.rows[i].1.as_deref();
            let Some(name) = self
                .sessions
                .iter()
                .find(|s| fits(pattern, s) && self.load(&s.name) < s.capacity)
                .map(|s| s.name.clone())
            else {
                continue;
            };
            let row = &mut self.rows[i].0;
            row.state = State::Running;
            row.attempts += 1;
            row.session = Some(name.clone());
            placed.push((row.slot, name));
        }
        placed
    }

    /// The stop ended, as reported by whoever runs it. Whatever its row says (a session that answered
    /// and left may have put it back in the queue first), an end that was reported closes it.
    pub fn finish(&mut self, slot: u64, ok: bool) {
        if let Some((r, _)) = self
            .rows
            .iter_mut()
            .find(|(r, _)| r.slot == slot && matches!(r.state, State::Queued | State::Running))
        {
            r.state = if ok { State::Done } else { State::Failed };
        }
    }

    /// The stop's route stopped waiting for it (a cancel): it leaves the queue or frees its place.
    pub fn withdraw(&mut self, slot: u64) {
        if let Some((r, _)) = self
            .rows
            .iter_mut()
            .find(|(r, _)| r.slot == slot && matches!(r.state, State::Queued | State::Running))
        {
            r.state = State::Failed;
        }
    }

    /// Like `finish`, but only when `session` is the one holding the stop: a session that dropped
    /// and answers late is refused. False when it was refused.
    pub fn finish_by(&mut self, session: &str, slot: u64, ok: bool) -> bool {
        let held = self.rows.iter().any(|(r, _)| {
            r.slot == slot && r.state == State::Running && r.session.as_deref() == Some(session)
        });
        if held {
            self.finish(slot, ok);
        }
        held
    }

    /// The session is gone. Its stops are interrupted: each goes back to the queue once, and the
    /// second time it fails. Lines are for the log.
    pub fn drop_session(&mut self, name: &str) -> Vec<String> {
        self.sessions.retain(|s| s.name != name);
        let mut notes = Vec::new();
        for (r, _) in self
            .rows
            .iter_mut()
            .filter(|(r, _)| r.state == State::Running && r.session.as_deref() == Some(name))
        {
            r.session = None;
            if r.attempts < MAX_ATTEMPTS {
                r.state = State::Queued;
                notes.push(format!(
                    "stop {} interrupted: {name} dropped, queued for another session",
                    r.stop
                ));
            } else {
                r.state = State::Failed;
                notes.push(format!(
                    "stop {} interrupted again: {name} dropped, not retried a second time",
                    r.stop
                ));
            }
        }
        notes
    }

    pub fn rows(&self) -> Vec<Row> {
        self.rows.iter().map(|(r, _)| r.clone()).collect()
    }

    /// Forgets the stops that ended (done or failed), so the queue a status shows does not grow with
    /// every journey. A route does it as it starts, which leaves the last journey's rows in view until then.
    pub fn prune(&mut self) {
        self.rows
            .retain(|(r, _)| !matches!(r.state, State::Done | State::Failed));
    }
}

/// How many attached sessions the route needs at its widest point: the most attached stops
/// that sit at the same depth of the connections (a route without connections runs one stop at a time).
pub fn widest(wf: &Route) -> usize {
    let attached: Vec<usize> = (0..wf.stops.len())
        .filter(|&i| wf.stops[i].runtime == crate::route::Runtime::Attached)
        .collect();
    if wf.connections.is_empty() {
        return attached.len().min(1);
    }
    let dag = crate::route::graph::Dag::of(wf);
    if dag.order.len() < wf.stops.len() {
        return attached.len();
    }
    let mut depth = vec![0usize; wf.stops.len()];
    for &i in &dag.order {
        for &t in &dag.next[i] {
            depth[t] = depth[t].max(depth[i] + 1);
        }
    }
    let mut per = std::collections::BTreeMap::new();
    for i in attached {
        *per.entry(depth[i]).or_insert(0usize) += 1;
    }
    per.into_values().max().unwrap_or(0)
}
