use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio::time::{sleep, sleep_until, Instant, Sleep};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::ask::{Ask, Asked};
use super::host::{CliError, CliHost, CliLaunch, LiveCap, PermissionMode, SessionStart};
use super::registry::{Caps, Change, Journey, JourneyEvent, Refusal, Registry};
use super::slots::{Slot, Slots};
use super::watch::{CliEnd, CliEvent, CliState};
use crate::route::sched::{JourneyState, Status};
use crate::route::{HostError, StopOutcome};
use crate::run::ShiftStatus;

pub trait Link: Send + Sync {
    fn open(&self, cli: Uuid, caps: &[LiveCap], asked: mpsc::Sender<Asked>) -> io::Result<PathBuf>;
    fn bind(&self, cli: Uuid, pid: u32);
    fn close(&self, cli: Uuid);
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
    pub caps: Vec<LiveCap>,
    pub account: String,
    pub writes: bool,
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

struct Entry {
    cancel: CancellationToken,
    _slot: Slot,
}

struct Inner {
    registry: Registry,
    journeys: BTreeMap<Uuid, Entry>,
    waiting: Vec<Waiter>,
    gates: BTreeMap<Uuid, oneshot::Sender<String>>,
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
            gate_wait: Duration::from_secs(60),
            delivery_wait: Duration::from_secs(15),
            poll: Duration::from_millis(250),
            other_shifts: AtomicUsize::new(0),
            caps,
            host,
            link,
            slots,
            inner: Mutex::new(Inner {
                registry: Registry::new(caps),
                journeys: BTreeMap::new(),
                waiting: Vec::new(),
                gates: BTreeMap::new(),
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
        self.lock()
            .waiting
            .iter()
            .filter_map(|w| Some((w.journey, w.run.stop.clone(), w.why.clone()?)))
            .collect()
    }

    pub fn begin(&self, journey: Uuid, route: &str, project: &Path) -> Result<(), Refusal> {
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
        let state = JourneyState::Running;
        self.emit(&mut inner, journey, Change::State { state });
        let cancel = CancellationToken::new();
        inner.journeys.insert(
            journey,
            Entry {
                cancel,
                _slot: slot,
            },
        );
        Ok(())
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
                        j.clis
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
                () = cancel.cancelled() => return Err(self.leave(journey, cli, id)),
                () = journey_cancel.cancelled() => return Err(self.leave(journey, cli, id)),
            }
        }
    }

    fn leave(&self, journey: Uuid, cli: Uuid, id: u64) -> HostError {
        let mut inner = self.lock();
        if let Some(at) = inner.waiting.iter().position(|w| w.id == id) {
            let granted = inner.waiting.remove(at).slots.is_some();
            drop(inner);
            if granted {
                self.ended(journey, cli, CliEnd::Stopped);
            }
        }
        HostError::Cancelled
    }

    pub async fn run_stop(
        &self,
        journey: Uuid,
        run: StopRun,
        cancel: &CancellationToken,
    ) -> Result<StopOutcome, HostError> {
        let journey_cancel = self
            .lock()
            .journeys
            .get(&journey)
            .map(|e| e.cancel.clone())
            .ok_or_else(|| {
                HostError::Failed(format!("journey {journey} was not started with begin"))
            })?;
        let (cli, slots) = self.admit(journey, &run, cancel, &journey_cancel).await?;
        let ran = self
            .drive(journey, cli, &run, cancel, &journey_cancel)
            .await;
        let status = match &ran {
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
        {
            let mut inner = self.lock();
            inner.gates.remove(&cli);
            let stop = run.stop.clone();
            self.emit(&mut inner, journey, Change::Stop { stop, status });
        }
        drop(slots);
        self.link.close(cli);
        self.changed.notify_waiters();
        ran
    }

    async fn drive(
        &self,
        journey: Uuid,
        cli: Uuid,
        run: &StopRun,
        cancel: &CancellationToken,
        journey_cancel: &CancellationToken,
    ) -> Result<StopOutcome, HostError> {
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
        let launch = CliLaunch {
            cli,
            session: SessionStart::New(Uuid::now_v7()),
            exe: run.exe.clone(),
            cwd: run.cwd.clone(),
            env: run.env.clone(),
            model: run.model.clone(),
            permission_mode: run.permission_mode,
            mcp_config,
            cols: 120,
            rows: 40,
        };
        let live = match self.host.start(launch, events_tx).await {
            Ok(live) => live,
            Err(e) => {
                self.ended(journey, cli, lost);
                return Err(HostError::Failed(e.to_string()));
            }
        };
        self.link.bind(cli, live.pid());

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
            if matches!(state, CliState::Idle) && awaiting.is_none() && !stuck {
                let next = if !sent_task {
                    Some((Typing::Task, task, run.prompt.clone()))
                } else if !late.is_empty() {
                    Some((Typing::Answer, Uuid::now_v7(), late.join("\n")))
                } else if turn_over && result.is_none() && !reminded {
                    let text = "Your last turn ended without a stop_result call. If the task is done, call stop_result now with a summary. If you cannot finish it, call stop_result with completed set to false and say why.";
                    Some((Typing::Reminder, Uuid::now_v7(), text.to_owned()))
                } else {
                    None
                };
                if let Some((kind, delivery, text)) = next {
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
                event = events.recv() => {
                    let Some(event) = event else {
                        break Err(HostError::Failed("the CLI crashed: its event channel closed".to_owned()));
                    };
                    {
                        let mut inner = self.lock();
                        let change = Change::Cli { cli, event: event.clone() };
                        self.emit(&mut inner, journey, change);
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
                                if *end == CliEnd::Stopped {
                                    break Err(HostError::Cancelled);
                                }
                                break Err(HostError::Failed(format!(
                                    "the CLI crashed before it finished the stop ({end:?})"
                                )));
                            }
                            state = now;
                        }
                        CliEvent::PromptSeen { .. } => awaiting = None,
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
                        CliEvent::Session { .. } | CliEvent::Usage { .. } => {}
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
                            let text: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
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
                                say(self, Some(question.clone()));
                                gate = Some(Gate {
                                    question,
                                    answer,
                                    timer: Box::pin(sleep(self.gate_wait)),
                                    reply: Some(reply),
                                });
                            }
                        }
                        Ask::Result { completed, summary } => {
                            const SUMMARY_MAX: usize = 64 * 1024;
                            if result.is_some() {
                                let _ = reply.send(Err("stop_result was already called: the first one counts".to_owned()));
                            } else if summary.len() > SUMMARY_MAX {
                                let _ = reply.send(Err(format!("the summary is {} bytes and the limit is {SUMMARY_MAX}", summary.len())));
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
                                match g.reply.take() {
                                    Some(reply) => {
                                        let _ = reply.send(Ok(json!({ "answer": text })));
                                    }
                                    None => late.push(format!(
                                        "The person answered your question \"{}\": {text}",
                                        g.question
                                    )),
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

        let end = live.stop(self.grace).await;
        while let Ok(event) = events.try_recv() {
            let mut inner = self.lock();
            self.emit(&mut inner, journey, Change::Cli { cli, event });
        }
        self.ended(journey, cli, end);
        outcome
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
    }
}
