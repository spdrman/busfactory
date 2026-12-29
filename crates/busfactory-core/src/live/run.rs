use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio::time::{sleep, sleep_until, Instant, Sleep};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::ask::{Ask, Asked};
use super::host::{
    CliError, CliHost, CliLaunch, LiveCap, LiveCli, PermissionMode, SessionStart, SUMMARY_MAX,
};
use super::journal::{CliFact, CliJournal};
use super::registry::{Caps, Change, Journey, JourneyEvent, Refusal, Registry};
use super::resume::{Action, Ground, Plan, System, RESUME_PROMPT};
use super::slots::{Slot, Slots};
use super::watch::{CliEnd, CliEvent, CliState};
use crate::persist::fs::write_atomic;
use crate::redact::Redactor;
use crate::route::sched::{JourneyState, Status};
use crate::route::{HostError, StopOutcome};
use crate::run::{RunCost, ShiftStatus};
use crate::shown::is_hidden;

pub trait Link: Send + Sync {
    fn open(&self, cli: Uuid, caps: &[LiveCap], asked: mpsc::Sender<Asked>) -> io::Result<PathBuf>;
    fn bind(&self, cli: Uuid, pid: u32);
    fn close(&self, cli: Uuid);
    fn tools(&self, _caps: &[LiveCap]) -> Vec<String> {
        Vec::new()
    }
}

pub struct Keep {
    pub dir: PathBuf,
    pub journal: CliJournal,
    pub plans: Vec<Plan>,
}

#[derive(Clone, Debug)]
pub struct StopRun {
    pub stop: String,
    pub attempt: u32,
    pub prompt: String,
    pub exe: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub tools: Option<Vec<String>>,
    pub denied_tools: Vec<String>,
    pub instructions: String,
    pub caps: Vec<LiveCap>,
    pub account: String,
    pub writes: bool,
    pub until: Option<Instant>,
    pub max_cost_usd: Option<f64>,
    pub journey_max_cost_usd: Option<f64>,
    pub run_max_cost_usd: Option<f64>,
}

struct Waiter {
    id: u64,
    journey: Uuid,
    cli: Uuid,
    run: StopRun,
    checkout: String,
    why: Option<Refusal>,
    slots: Option<Vec<Slot>>,
}

struct Kept {
    dir: PathBuf,
    journal: Arc<Mutex<CliJournal>>,
    plans: Vec<Plan>,
}

struct Running {
    live: Option<Arc<dyn LiveCli>>,
    end: Option<oneshot::Sender<HostError>>,
}

struct Entry {
    cancel: CancellationToken,
    kept: Option<Kept>,
    _slot: Slot,
}

struct Inner {
    registry: Registry,
    journeys: BTreeMap<Uuid, Entry>,
    waiting: Vec<Waiter>,
    gates: BTreeMap<Uuid, oneshot::Sender<String>>,
    running: BTreeMap<Uuid, Running>,
    size: (u16, u16),
    next: u64,
}

struct Gate {
    question: String,
    answer: oneshot::Receiver<String>,
    timer: Pin<Box<Sleep>>,
    reply: Option<oneshot::Sender<Result<Value, String>>>,
}

pub struct Journeys {
    pub grace: Duration,
    pub gate_wait: Duration,
    pub delivery_wait: Duration,
    pub poll: Duration,
    pub other_shifts: AtomicUsize,
    pub redactor: Redactor,
    pub unattended: bool,
    pub run_cost: Option<Arc<RunCost>>,
    quitting: AtomicBool,
    caps: Caps,
    host: Arc<dyn CliHost>,
    link: Arc<dyn Link>,
    slots: Slots,
    inner: Mutex<Inner>,
    events: broadcast::Sender<JourneyEvent>,
    changed: Notify,
}

impl Journeys {
    pub fn new(host: Arc<dyn CliHost>, link: Arc<dyn Link>, slots: Slots, caps: Caps) -> Self {
        Self {
            grace: Duration::from_secs(5),
            gate_wait: Duration::from_secs(55),
            delivery_wait: Duration::from_secs(15),
            poll: Duration::from_millis(250),
            other_shifts: AtomicUsize::new(0),
            redactor: Redactor::new(),
            unattended: false,
            run_cost: None,
            quitting: AtomicBool::new(false),
            caps,
            host,
            link,
            slots,
            inner: Mutex::new(Inner {
                registry: Registry::new(caps),
                journeys: BTreeMap::new(),
                waiting: Vec::new(),
                gates: BTreeMap::new(),
                running: BTreeMap::new(),
                size: (120, 40),
                next: 0,
            }),
            events: broadcast::channel(4096).0,
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, inner: &mut Inner, journey: Uuid, change: Change) {
        let at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let event = JourneyEvent {
            journey,
            at_unix_ms,
            change,
        };
        inner.registry.apply(&event);
        let _ = self.events.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JourneyEvent> {
        self.events.subscribe()
    }

    pub fn snapshot(&self) -> BTreeMap<Uuid, Journey> {
        self.lock().registry.journeys().clone()
    }

    pub fn waiting(&self) -> Vec<(Uuid, String, Refusal)> {
        let inner = self.lock();
        let journeys = inner.registry.journeys().iter();
        let held = journeys.flat_map(|(id, journey)| {
            journey.held.iter().map(|(stop, reason)| {
                let reason = reason.clone();
                (*id, stop.clone(), Refusal::Approval { reason })
            })
        });
        inner
            .waiting
            .iter()
            .filter_map(|w| Some((w.journey, w.run.stop.clone(), w.why.clone()?)))
            .chain(held)
            .collect()
    }

    fn over_cost(&self, journey: Uuid, run: &StopRun) -> Option<String> {
        let costs = self.lock().registry.journeys().get(&journey)?.costs();
        let own = costs.get(&run.stop).copied().unwrap_or_default();
        let all: f64 = costs.values().sum();
        [
            (
                "this journey",
                all,
                run.journey_max_cost_usd,
                "live.max_cost_usd",
            ),
            (
                "this journey",
                all,
                run.run_max_cost_usd,
                "the limit it was started with",
            ),
            (
                "this stop",
                own,
                run.max_cost_usd,
                "the driver's max_cost_usd",
            ),
        ]
        .into_iter()
        .find_map(|(what, spent, max, from)| {
            let max = max.filter(|max| spent >= *max)?;
            Some(format!(
                "{what} cost an estimated ${spent:.2} and the limit is ${max:.2} ({from})"
            ))
        })
        .or_else(|| self.run_cost.as_ref()?.over())
    }

    pub async fn wait_until(
        &self,
        journey: Uuid,
        run: &StopRun,
        cancel: &CancellationToken,
        ready: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), HostError> {
        struct Held<'a>(&'a Journeys, Uuid, &'a str);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                self.0.hold(self.1, self.2, None);
            }
        }
        let began = Instant::now();
        let Err(mut why) = ready() else {
            return Ok(());
        };
        let pause = self
            .poll
            .max(Duration::from_secs(1))
            .max(began.elapsed() * 10);
        self.hold(journey, &run.stop, Some(why.clone()));
        if self.unattended {
            return Err(HostError::Stop(why));
        }
        let held = Held(self, journey, &run.stop);
        let stopped = {
            let inner = self.lock();
            let entry = inner.journeys.get(&journey);
            entry.map(|e| e.cancel.clone()).unwrap_or_default()
        };
        loop {
            tokio::select! {
                () = sleep(pause) => {}
                () = passed(run.until) => return Err(out_of_time()),
                () = cancel.cancelled() => break,
                () = stopped.cancelled() => break,
            }
            match ready() {
                Ok(()) => return Ok(()),
                Err(now) if now != why => {
                    self.hold(journey, &run.stop, Some(now.clone()));
                    why = now;
                }
                Err(_) => {}
            }
        }
        drop(held);
        self.unless_quitting(Err(HostError::Cancelled)).await
    }

    pub fn holds(&self, journey: Uuid, stop: &str) -> bool {
        let inner = self.lock();
        let journey = inner.registry.journeys().get(&journey);
        journey.is_some_and(|j| j.held.contains_key(stop))
    }

    pub fn hold(&self, journey: Uuid, stop: &str, reason: Option<String>) {
        let stop = stop.to_owned();
        self.emit(&mut self.lock(), journey, Change::Held { stop, reason });
    }

    pub fn begin(
        &self,
        journey: Uuid,
        route: &str,
        project: &Path,
        spent: BTreeMap<String, f64>,
    ) -> Result<(), Refusal> {
        let mut inner = self.lock();
        if inner.journeys.contains_key(&journey) {
            return Ok(());
        }
        if inner.registry.journeys().contains_key(&journey) {
            self.emit(&mut inner, journey, Change::Closed);
        }
        inner.registry.room_for_journey()?;
        let max = self.caps.journeys;
        let slot = self
            .slots
            .take("journey", "", max)
            .map_err(|e| Refusal::Files {
                reason: e.to_string(),
            })?
            .ok_or(Refusal::Journeys { live: max, max })?;
        let started = Change::Started {
            route: route.to_owned(),
            project: project.to_owned(),
        };
        self.emit(&mut inner, journey, started);
        self.emit(&mut inner, journey, Change::Spent { by_stop: spent });
        let state = JourneyState::Running;
        self.emit(&mut inner, journey, Change::State { state });
        let cancel = CancellationToken::new();
        inner.journeys.insert(
            journey,
            Entry {
                cancel,
                kept: None,
                _slot: slot,
            },
        );
        Ok(())
    }

    pub fn keep(&self, journey: Uuid, keep: Keep) {
        let mut inner = self.lock();
        if let Some(entry) = inner.journeys.get_mut(&journey) {
            entry.kept = Some(Kept {
                dir: keep.dir,
                journal: Arc::new(Mutex::new(keep.journal)),
                plans: keep.plans,
            });
        }
    }

    fn record(&self, journey: Uuid, cli: Uuid, fact: CliFact) -> io::Result<()> {
        let journal = self
            .lock()
            .journeys
            .get(&journey)
            .and_then(|e| Some(e.kept.as_ref()?.journal.clone()));
        journal.map_or(Ok(()), |j| {
            j.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record(cli, fact)
        })
    }

    fn hear(&self, journey: Uuid, cli: Uuid, event: &CliEvent) -> io::Result<()> {
        let cost = match event {
            CliEvent::Usage { usage } => usage.estimated_cost_usd,
            _ => None,
        };
        let known = cost.is_none() || {
            let inner = self.lock();
            let row = inner.registry.journeys().get(&journey);
            let usage = row.and_then(|j| j.clis.get(&cli)?.usage.as_ref());
            usage.and_then(|usage| usage.estimated_cost_usd) == cost
        };
        let written = match cost.filter(|_| !known) {
            Some(usd) => {
                let usd_micros = (usd * 1e6).round() as u64;
                self.record(journey, cli, CliFact::Cost { usd_micros })
            }
            None => Ok(()),
        };
        let event = event.clone();
        let mut inner = self.lock();
        let spent = |inner: &Inner| {
            let journey = inner.registry.journeys().get(&journey);
            journey.map_or(0.0, Journey::cost_usd)
        };
        let before = spent(&inner);
        self.emit(&mut inner, journey, Change::Cli { cli, event });
        if let Some(run) = &self.run_cost {
            run.add(spent(&inner) - before);
        }
        written
    }

    pub fn clis(&self) -> usize {
        self.lock()
            .registry
            .journeys()
            .values()
            .map(Journey::live_clis)
            .sum()
    }

    pub fn live(&self, cli: Uuid) -> Option<Arc<dyn LiveCli>> {
        self.lock().running.get(&cli)?.live.clone()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let live: Vec<Arc<dyn LiveCli>> = {
            let mut inner = self.lock();
            inner.size = (cols.max(20), rows.max(5));
            inner
                .running
                .values()
                .filter_map(|r| r.live.clone())
                .collect()
        };
        for cli in live {
            let _ = cli.resize(cols.max(20), rows.max(5));
        }
    }

    pub fn end_stop(&self, cli: Uuid, again: bool) -> bool {
        let end = self.lock().running.get_mut(&cli).and_then(|r| r.end.take());
        let why = if again {
            HostError::Failed("a person failed this stop".to_owned())
        } else {
            HostError::Stop("a person stopped this stop".to_owned())
        };
        end.is_some_and(|e| e.send(why).is_ok())
    }

    pub async fn quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        let going: Vec<Uuid> = self.lock().journeys.keys().copied().collect();
        let mut stops: Vec<_> = going.iter().map(|id| Box::pin(self.stop(*id))).collect();
        std::future::poll_fn(|cx| {
            stops.retain_mut(|s| std::future::Future::poll(s.as_mut(), cx).is_pending());
            if stops.is_empty() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }

    pub fn finish(&self, journey: Uuid, state: JourneyState) {
        let mut inner = self.lock();
        let state = match state {
            JourneyState::WaitingApproval | JourneyState::RequiresReconciliation => {
                JourneyState::Interrupted
            }
            other => other,
        };
        self.emit(&mut inner, journey, Change::State { state });
        inner.journeys.remove(&journey);
        drop(inner);
        self.changed.notify_waiters();
    }

    pub async fn stop(&self, journey: Uuid) {
        if let Some(entry) = self.lock().journeys.get(&journey) {
            entry.cancel.cancel();
        }
        let ended = async {
            loop {
                {
                    let inner = self.lock();
                    let quiet = inner.registry.journeys().get(&journey).is_none_or(|j| {
                        j.held.is_empty()
                            && j.clis
                                .values()
                                .all(|c| matches!(c.state, CliState::Ended { .. }))
                    }) && inner.waiting.iter().all(|w| w.journey != journey);
                    if quiet {
                        return;
                    }
                }
                sleep(self.poll).await;
            }
        };
        let _ = tokio::time::timeout(self.grace + Duration::from_secs(10), ended).await;
    }

    pub fn answer(&self, cli: Uuid, text: &str) -> bool {
        let gate = self.lock().gates.remove(&cli);
        gate.is_some_and(|g| g.send(text.to_owned()).is_ok())
    }

    fn try_admit(&self, inner: &Inner, w: &Waiter) -> Result<Vec<Slot>, Refusal> {
        inner
            .registry
            .room_for_cli(&w.run.account, self.other_shifts.load(Ordering::Relaxed))?;
        let files = |e: io::Error| Refusal::Files {
            reason: e.to_string(),
        };
        let Caps {
            shifts,
            clis_per_account,
            ..
        } = self.caps;
        let mut held =
            vec![self
                .slots
                .take("cli", "", shifts)
                .map_err(files)?
                .ok_or(Refusal::Shifts {
                    live: shifts,
                    max: shifts,
                })?];
        held.push(
            self.slots
                .take("account", &w.run.account, clis_per_account)
                .map_err(files)?
                .ok_or_else(|| Refusal::Account {
                    account: w.run.account.clone(),
                    live: clis_per_account,
                    max: clis_per_account,
                })?,
        );
        if w.run.writes {
            held.push(
                self.slots
                    .take("checkout", &w.checkout, 1)
                    .map_err(files)?
                    .ok_or_else(|| Refusal::Checkout {
                        path: w.checkout.clone(),
                    })?,
            );
        }
        Ok(held)
    }

    fn pump(&self, inner: &mut Inner) {
        let mut waiting = std::mem::take(&mut inner.waiting);
        for w in waiting.iter_mut().filter(|w| w.slots.is_none()) {
            match self.try_admit(inner, w) {
                Ok(slots) => {
                    w.slots = Some(slots);
                    w.why = None;
                    let started = Change::CliStarted {
                        cli: w.cli,
                        stop: w.run.stop.clone(),
                        attempt: w.run.attempt,
                        account: w.run.account.clone(),
                    };
                    self.emit(inner, w.journey, started);
                    let stop = w.run.stop.clone();
                    let status = Status::Running;
                    self.emit(inner, w.journey, Change::Stop { stop, status });
                }
                Err(why) => w.why = Some(why),
            }
        }
        inner.waiting = waiting;
    }

    fn ended(&self, journey: Uuid, cli: Uuid, end: CliEnd) {
        let mut inner = self.lock();
        let live = inner
            .registry
            .journeys()
            .get(&journey)
            .and_then(|j| j.clis.get(&cli))
            .is_some_and(|c| !matches!(c.state, CliState::Ended { .. }));
        if live {
            let state = CliState::Ended { end };
            let event = CliEvent::State { state };
            self.emit(&mut inner, journey, Change::Cli { cli, event });
        }
    }

    async fn admit(
        &self,
        journey: Uuid,
        run: &StopRun,
        cancel: &CancellationToken,
        journey_cancel: &CancellationToken,
    ) -> Result<(Uuid, Vec<Slot>), HostError> {
        let cli = Uuid::now_v7();
        let id = {
            let mut inner = self.lock();
            let id = inner.next;
            inner.next += 1;
            let checkout = run.cwd.canonicalize().unwrap_or_else(|_| run.cwd.clone());
            inner.waiting.push(Waiter {
                id,
                journey,
                cli,
                run: run.clone(),
                checkout: checkout.to_string_lossy().into_owned(),
                why: None,
                slots: None,
            });
            id
        };
        let _leaving = Leaving {
            journeys: self,
            journey,
            cli,
            id,
        };
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut inner = self.lock();
                self.pump(&mut inner);
                if let Some(at) = inner.waiting.iter().position(|w| w.id == id) {
                    if let Some(slots) = inner.waiting[at].slots.take() {
                        inner.waiting.remove(at);
                        return Ok((cli, slots));
                    }
                    if let Some(Refusal::Files { reason }) = &inner.waiting[at].why {
                        let reason = reason.clone();
                        inner.waiting.remove(at);
                        return Err(HostError::Failed(reason));
                    }
                }
            }
            tokio::select! {
                () = &mut notified => {}
                () = sleep(self.poll) => {}
                () = cancel.cancelled() => return Err(HostError::Cancelled),
                () = journey_cancel.cancelled() => return Err(HostError::Cancelled),
                () = passed(run.until) => return Err(out_of_time()),
            }
        }
    }

    pub async fn run_stop(
        &self,
        journey: Uuid,
        run: StopRun,
        cancel: &CancellationToken,
        ready: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<StopOutcome, HostError> {
        let journey_cancel = self
            .lock()
            .journeys
            .get(&journey)
            .map(|e| e.cancel.clone())
            .ok_or_else(|| {
                HostError::Failed(format!("journey {journey} was not started with begin"))
            })?;
        let (plan, dir) = {
            let mut inner = self.lock();
            let kept = inner
                .journeys
                .get_mut(&journey)
                .and_then(|e| e.kept.as_mut());
            match kept {
                Some(kept) => {
                    let mine = kept.plans.iter().rposition(|p| p.stop == run.stop);
                    let plan = mine.map(|at| kept.plans.remove(at));
                    kept.plans.retain(|p| p.stop != run.stop);
                    (plan, Some(kept.dir.clone()))
                }
                None => (None, None),
            }
        };
        let recorded = match plan.as_ref().map(|p| &p.action) {
            Some(Action::ReportResult {
                completed,
                summary_file,
            }) => {
                let file = Path::new(summary_file).file_name().unwrap_or_default();
                let summary = std::fs::read_to_string(dir.unwrap_or_default().join(file));
                Some(
                    summary
                        .map(|s| finished(*completed, s))
                        .map_err(|e| HostError::Failed(format!("the recorded result: {e}"))),
                )
            }
            Some(Action::ReportEnd { end }) => Some(Err(HostError::Failed(format!(
                "the CLI crashed before it finished the stop ({end:?})"
            )))),
            _ => None,
        };
        if let Some(ran) = recorded {
            self.settle(journey, &run.stop, &ran);
            return ran;
        }
        let (cli, slots) = loop {
            if let Some(why) = self.over_cost(journey, &run) {
                let ran = Err(HostError::Stop(why));
                self.settle(journey, &run.stop, &ran);
                return ran;
            }
            self.wait_until(journey, &run, cancel, ready).await?;
            let (cli, slots) = match self.admit(journey, &run, cancel, &journey_cancel).await {
                Ok(admitted) => admitted,
                Err(e) => {
                    let ran = self.unless_quitting(Err(e)).await;
                    self.settle(journey, &run.stop, &ran);
                    return ran;
                }
            };
            if self.over_cost(journey, &run).is_none() && ready().is_ok() {
                break (cli, slots);
            }
            self.ended(journey, cli, CliEnd::Stopped);
            drop(slots);
            self.changed.notify_waiters();
        };
        let ran = {
            let _closing = Closing {
                journeys: self,
                journey,
                cli,
            };
            self.drive(journey, cli, &run, plan, cancel, &journey_cancel)
                .await
        };
        drop(slots);
        self.changed.notify_waiters();
        let ran = self.unless_quitting(ran).await;
        self.settle(journey, &run.stop, &ran);
        ran
    }

    async fn unless_quitting<T>(&self, ran: Result<T, HostError>) -> Result<T, HostError> {
        if matches!(ran, Err(HostError::Cancelled)) && self.quitting.load(Ordering::SeqCst) {
            return std::future::pending().await;
        }
        ran
    }

    fn settle(&self, journey: Uuid, stop: &str, ran: &Result<StopOutcome, HostError>) {
        let status = match ran {
            Ok(out) if out.status == ShiftStatus::Completed => Status::Completed,
            Ok(_) => Status::Failed {
                retryable: true,
                reason: "the stop reported that it did not complete".to_owned(),
            },
            Err(HostError::Cancelled) => Status::Cancelled,
            Err(HostError::Failed(reason)) => Status::Failed {
                retryable: true,
                reason: reason.clone(),
            },
            Err(HostError::Stop(reason)) => Status::Failed {
                retryable: false,
                reason: reason.clone(),
            },
        };
        let stop = stop.to_owned();
        self.emit(&mut self.lock(), journey, Change::Stop { stop, status });
    }

    async fn person_says(
        &self,
        journey: Uuid,
        cli: Uuid,
        question: &str,
        until: Option<Instant>,
        ends: [&CancellationToken; 2],
        ended: &mut oneshot::Receiver<HostError>,
    ) -> Result<bool, HostError> {
        let ask = |question: Option<String>| {
            self.emit(&mut self.lock(), journey, Change::Asks { cli, question });
        };
        loop {
            let (tx, answer) = oneshot::channel();
            self.lock().gates.insert(cli, tx);
            ask(Some(question.to_owned()));
            let answer = tokio::select! {
                () = ends[0].cancelled() => return Err(HostError::Cancelled),
                () = ends[1].cancelled() => return Err(HostError::Cancelled),
                Ok(why) = &mut *ended => return Err(why),
                () = passed(until) => return Err(out_of_time()),
                answer = answer => answer.unwrap_or_default(),
            };
            match answer.trim() {
                "send" => {
                    ask(None);
                    return Ok(true);
                }
                "go on" => {
                    ask(None);
                    return Ok(false);
                }
                _ => {}
            }
        }
    }

    async fn drive(
        &self,
        journey: Uuid,
        cli: Uuid,
        run: &StopRun,
        plan: Option<Plan>,
        cancel: &CancellationToken,
        journey_cancel: &CancellationToken,
    ) -> Result<StopOutcome, HostError> {
        let (end_tx, mut person_ended) = oneshot::channel();
        self.lock().running.insert(
            cli,
            Running {
                live: None,
                end: Some(end_tx),
            },
        );
        let replaces = plan.as_ref().map(|p| p.cli);
        let mut session = SessionStart::New(Uuid::now_v7());
        let mut first = run.prompt.as_str();
        if let Some(plan) = plan {
            let go_on = match plan.action {
                Action::ResumeSession { .. } => true,
                Action::AskDelivery { .. } | Action::AskPerson => {
                    let question = "busfactory restarted and cannot tell whether the CLI got its task. Answer send to give the task to a new CLI, or go on to continue the old session";
                    let ends = [cancel, journey_cancel];
                    match self
                        .person_says(journey, cli, question, run.until, ends, &mut person_ended)
                        .await
                    {
                        Ok(again) => !again,
                        Err(why) => {
                            self.ended(journey, cli, CliEnd::Stopped);
                            return Err(why);
                        }
                    }
                }
                _ => false,
            };
            if go_on {
                session = SessionStart::Resume(plan.session);
                first = RESUME_PROMPT;
            }
        }
        let (asked_tx, mut asked_rx) = mpsc::channel::<Asked>(8);
        let lost = CliEnd::Exited { code: -1 };
        let mcp_config = match self.link.open(cli, &run.caps, asked_tx) {
            Ok(path) => path,
            Err(e) => {
                self.ended(journey, cli, lost);
                return Err(HostError::Failed(format!(
                    "the CLI's link was not opened: {e}"
                )));
            }
        };
        let (events_tx, mut events) = mpsc::channel::<CliEvent>(64);
        let (SessionStart::New(id) | SessionStart::Resume(id)) = session;
        let unwritten =
            |e: io::Error| HostError::Failed(format!("the CLI journal cannot be written: {e}"));
        let starting = CliFact::Starting {
            stop: run.stop.clone(),
            attempt: run.attempt,
            account: run.account.clone(),
            session: id,
            cwd: run.cwd.clone(),
            replaces,
        };
        if let Err(e) = self.record(journey, cli, starting) {
            self.ended(journey, cli, lost);
            return Err(unwritten(e));
        }
        let (cols, rows) = self.lock().size;
        let launch = CliLaunch {
            cli,
            session,
            exe: run.exe.clone(),
            cwd: run.cwd.clone(),
            env: run.env.clone(),
            model: run.model.clone(),
            permission_mode: run.permission_mode,
            tools: run.tools.clone(),
            denied_tools: run.denied_tools.clone(),
            instructions: run.instructions.clone(),
            mcp_config,
            allowed_tools: self.link.tools(&run.caps),
            cols,
            rows,
        };
        let live = match self.host.start(launch, events_tx).await {
            Ok(live) => live,
            Err(e) => {
                let _ = self.record(journey, cli, CliFact::Ended { end: lost.clone() });
                self.ended(journey, cli, lost);
                return Err(HostError::Failed(e.to_string()));
            }
        };
        self.link.bind(cli, live.pid());
        let (now, kept) = {
            let mut inner = self.lock();
            if let Some(running) = inner.running.get_mut(&cli) {
                running.live = Some(live.clone());
            }
            let kept = inner
                .journeys
                .get(&journey)
                .and_then(|e| Some(e.kept.as_ref()?.dir.clone()));
            (inner.size, kept)
        };
        if now != (cols, rows) {
            let _ = live.resize(now.0, now.1);
        }
        if kept.is_some() {
            let pid = live.pid();
            let ground = System {
                claude_home: PathBuf::new(),
            };
            let began = ground.began(pid).await.unwrap_or_default();
            if let Err(e) = self.record(journey, cli, CliFact::Started { pid, began }) {
                let end = live.stop(self.grace).await;
                self.ended(journey, cli, end);
                return Err(unwritten(e));
            }
        }

        enum GateEvent {
            Answered(Option<String>),
            Slow,
        }

        async fn gate_event(gate: &mut Option<Gate>) -> GateEvent {
            let Some(g) = gate else {
                return std::future::pending().await;
            };
            if g.reply.is_some() {
                tokio::select! {
                    answer = &mut g.answer => GateEvent::Answered(answer.ok()),
                    () = g.timer.as_mut() => GateEvent::Slow,
                }
            } else {
                GateEvent::Answered((&mut g.answer).await.ok())
            }
        }

        enum Typing {
            Task,
            Answer,
            Reminder,
        }
        let task = Uuid::now_v7();
        let mut state = CliState::Starting;
        let mut result: Option<(bool, String)> = None;
        let mut by_person = false;
        let (mut sent_task, mut turn_over) = (false, false);
        let (mut reminded, mut asked_person, mut stuck) = (false, false, false);
        let mut awaiting: Option<Instant> = None;
        let mut asks_open = true;
        let mut late: Vec<String> = Vec::new();
        let mut gate: Option<Gate> = None;
        let say = |this: &Self, question: Option<String>| {
            let mut inner = this.lock();
            this.emit(&mut inner, journey, Change::Asks { cli, question });
        };

        let outcome: Result<StopOutcome, HostError> = loop {
            if matches!(state, CliState::Idle) && awaiting.is_none() && !stuck && gate.is_none() {
                let next = if !sent_task {
                    Some((Typing::Task, task, first.to_owned()))
                } else if !late.is_empty() {
                    Some((Typing::Answer, Uuid::now_v7(), late.join("\n")))
                } else if turn_over && result.is_none() && !reminded {
                    let text = "Your last turn ended without a stop_result call. If the task is done, call stop_result now with a summary. If you cannot finish it, call stop_result with completed set to false and say why.";
                    Some((Typing::Reminder, Uuid::now_v7(), text.to_owned()))
                } else {
                    None
                };
                if let Some((kind, delivery, text)) = next {
                    let sha256 = Sha256::digest(text.as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    if matches!(kind, Typing::Task) {
                        let sending = CliFact::PromptSending { delivery, sha256 };
                        if let Err(e) = self.record(journey, cli, sending) {
                            break Err(unwritten(e));
                        }
                    }
                    match live.prompt(delivery, &run.stop, &text).await {
                        Ok(()) => {
                            awaiting = Some(Instant::now() + self.delivery_wait);
                            turn_over = false;
                            match kind {
                                Typing::Task => sent_task = true,
                                Typing::Answer => late.clear(),
                                Typing::Reminder => reminded = true,
                            }
                        }
                        Err(CliError::NotIdle(_)) => {}
                        Err(e) => break Err(HostError::Failed(e.to_string())),
                    }
                } else if turn_over && result.is_none() && reminded && !asked_person {
                    asked_person = true;
                    let why =
                        "this stop ended its turn twice without stop_result: it needs a person";
                    say(self, Some(why.to_owned()));
                }
            }
            tokio::select! {
                () = cancel.cancelled() => break Err(HostError::Cancelled),
                () = journey_cancel.cancelled() => break Err(HostError::Cancelled),
                Ok(why) = &mut person_ended => {
                    by_person = true;
                    break Err(why);
                }
                () = passed(run.until) => break Err(out_of_time()),
                event = events.recv() => {
                    let Some(event) = event else {
                        break Err(HostError::Failed("the CLI crashed: its event channel closed".to_owned()));
                    };
                    if let Err(e) = self.hear(journey, cli, &event) {
                        break Err(unwritten(e));
                    }
                    match event {
                        CliEvent::State { state: now } => {
                            if matches!(now, CliState::Working) {
                                awaiting = None;
                                stuck = false;
                                turn_over = false;
                                if asked_person {
                                    asked_person = false;
                                    say(self, None);
                                }
                            }
                            if let CliState::Ended { end } = &now {
                                break Err(HostError::Failed(format!(
                                    "the CLI crashed before it finished the stop ({end:?})"
                                )));
                            }
                            state = now;
                        }
                        CliEvent::PromptSeen { delivery } => {
                            awaiting = None;
                            if let Err(e) = self.record(journey, cli, CliFact::PromptSeen { delivery }) {
                                break Err(unwritten(e));
                            }
                        }
                        CliEvent::TurnEnded { failed: Some(error) } if error == "interrupted" => {
                            if gate.is_some() {
                                continue;
                            }
                            asked_person = true;
                            say(self, Some("a person interrupted the turn: go on in the CLI, or fail the stop".to_owned()));
                        }
                        CliEvent::TurnEnded { failed: Some(error) } => {
                            let why = format!("the CLI's turn failed: {error}");
                            break Err(if matches!(error.as_str(), "rate_limit" | "server_error") {
                                HostError::Failed(why)
                            } else {
                                HostError::Stop(why)
                            });
                        }
                        CliEvent::TurnEnded { failed: None } => {
                            if let Some((completed, summary)) = result.take() {
                                break Ok(finished(completed, summary));
                            }
                            turn_over = true;
                        }
                        CliEvent::Session { session } => {
                            if let Err(e) = self.record(journey, cli, CliFact::Session { session }) {
                                break Err(unwritten(e));
                            }
                        }
                        CliEvent::Usage { .. } => {
                            if let Some(why) = self.over_cost(journey, run) {
                                break Err(HostError::Stop(why));
                            }
                        }
                    }
                }
                asked = asked_rx.recv(), if asks_open => {
                    let Some(Asked { ask, reply, .. }) = asked else {
                        asks_open = false;
                        continue;
                    };
                    match ask {
                        Ask::Status {} => {
                            let inner = self.lock();
                            let j = inner.registry.journeys().get(&journey);
                            let _ = reply.send(Ok(json!({
                                "route": j.map(|j| j.route.clone()),
                                "state": j.map(|j| j.state),
                                "stops": j.map(|j| j.stops.clone()),
                                "own": { "stop": run.stop, "attempt": run.attempt, "state": state },
                            })));
                        }
                        Ask::NextStop {} => {
                            let _ = reply.send(Ok(if result.is_some() {
                                json!({ "stop": run.stop, "prompt": null, "message": "there is nothing more: you already gave your result" })
                            } else {
                                json!({ "stop": run.stop, "prompt": run.prompt })
                            }));
                        }
                        Ask::Note { text } => {
                            let text: String = self.redactor.redact(&text).chars().filter(|c| !is_hidden(*c)).take(200).collect();
                            let mut inner = self.lock();
                            self.emit(&mut inner, journey, Change::Note { cli, text });
                            let _ = reply.send(Ok(json!({ "ok": true })));
                        }
                        Ask::Gate { question } => {
                            if gate.is_some() {
                                let _ = reply.send(Err("one question at a time: the last one is not answered yet".to_owned()));
                            } else {
                                let (tx, answer) = oneshot::channel();
                                self.lock().gates.insert(cli, tx);
                                say(self, Some(self.redactor.redact(&question).into_owned()));
                                gate = Some(Gate {
                                    question,
                                    answer,
                                    timer: Box::pin(sleep(self.gate_wait)),
                                    reply: Some(reply),
                                });
                            }
                        }
                        Ask::Result { completed, summary } => {
                            if result.is_some() {
                                let _ = reply.send(Err("stop_result was already called: the first one counts".to_owned()));
                            } else if summary.len() > SUMMARY_MAX {
                                let _ = reply.send(Err(format!("the summary is {} bytes and the limit is {SUMMARY_MAX}", summary.len())));
                            } else if let Err(e) = self.keep_result(journey, cli, kept.as_deref(), completed, &summary) {
                                let _ = reply.send(Err(format!("the result could not be recorded, call stop_result again: {e}")));
                            } else {
                                let _ = reply.send(Ok(json!({ "recorded": true })));
                                if turn_over {
                                    break Ok(finished(completed, summary));
                                }
                                result = Some((completed, summary));
                            }
                        }
                    }
                }
                got = gate_event(&mut gate) => {
                    match got {
                        GateEvent::Slow => {
                            if let Some(reply) = gate.as_mut().and_then(|g| g.reply.take()) {
                                let _ = reply.send(Ok(json!({
                                    "pending": true,
                                    "message": "the person has not answered yet: the answer comes as your next message",
                                })));
                            }
                        }
                        GateEvent::Answered(text) => {
                            if let (Some(mut g), Some(text)) = (gate.take(), text) {
                                let heard = g.reply.take().is_some_and(|r| r.send(Ok(json!({ "answer": text }))).is_ok());
                                if !heard {
                                    late.push(format!(
                                        "The person answered your question \"{}\": {text}",
                                        g.question
                                    ));
                                }
                            }
                            gate = None;
                            say(self, None);
                        }
                    }
                }
                () = sleep_until(awaiting.unwrap_or_else(Instant::now)), if awaiting.is_some() => {
                    awaiting = None;
                    stuck = true;
                    asked_person = true;
                    say(self, Some("the prompt was typed and the CLI did not take it: it needs a person".to_owned()));
                }
            }
        };

        while let Ok(Asked { ask, reply, .. }) = asked_rx.try_recv() {
            let Ask::Result { completed, summary } = ask else {
                continue;
            };
            if result.is_none()
                && summary.len() <= SUMMARY_MAX
                && self
                    .keep_result(journey, cli, kept.as_deref(), completed, &summary)
                    .is_ok()
            {
                let _ = reply.send(Ok(json!({ "recorded": true })));
                result = Some((completed, summary));
            }
        }
        let decided = by_person || cancel.is_cancelled() || journey_cancel.is_cancelled();
        let outcome = match (outcome, result) {
            (Err(_), Some((completed, summary))) if !decided => Ok(finished(completed, summary)),
            (outcome, _) => outcome,
        };

        let end = live.stop(self.grace).await;
        while let Ok(event) = events.try_recv() {
            let _ = self.hear(journey, cli, &event);
        }
        let _ = self.record(journey, cli, CliFact::Ended { end: end.clone() });
        self.ended(journey, cli, end);
        outcome
    }

    fn keep_result(
        &self,
        journey: Uuid,
        cli: Uuid,
        dir: Option<&Path>,
        completed: bool,
        summary: &str,
    ) -> io::Result<()> {
        let Some(dir) = dir else { return Ok(()) };
        let summary_file = format!("result-{}.txt", cli.simple());
        write_atomic(
            &dir.join(&summary_file),
            self.redactor.redact(summary).as_bytes(),
        )?;
        let fact = CliFact::Result {
            completed,
            summary_file,
        };
        self.record(journey, cli, fact)
    }
}

async fn passed(until: Option<Instant>) {
    match until {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn out_of_time() -> HostError {
    HostError::Failed("the journey's max_wall_seconds passed".to_owned())
}

struct Leaving<'a> {
    journeys: &'a Journeys,
    journey: Uuid,
    cli: Uuid,
    id: u64,
}

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        let mut inner = self.journeys.lock();
        let Some(at) = inner.waiting.iter().position(|w| w.id == self.id) else {
            return;
        };
        let granted = inner.waiting.remove(at).slots.is_some();
        drop(inner);
        if granted {
            self.journeys.ended(self.journey, self.cli, CliEnd::Stopped);
        }
        self.journeys.changed.notify_waiters();
    }
}

struct Closing<'a> {
    journeys: &'a Journeys,
    journey: Uuid,
    cli: Uuid,
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.journeys.link.close(self.cli);
        {
            let mut inner = self.journeys.lock();
            inner.gates.remove(&self.cli);
            inner.running.remove(&self.cli);
        }
        self.journeys.ended(self.journey, self.cli, CliEnd::Stopped);
    }
}

fn finished(completed: bool, summary: String) -> StopOutcome {
    StopOutcome {
        status: if completed {
            ShiftStatus::Completed
        } else {
            ShiftStatus::Failed
        },
        wrapped: summary.clone(),
        summary,
        error: None,
        cost_usd: None,
    }
}
