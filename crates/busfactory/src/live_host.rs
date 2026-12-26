use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use busfactory_control::{JourneyLink, Operator};
use busfactory_core::live::{
    telemetry, Asked, Caps, Change, CliEnd, CliEvent, CliState, Journey, JourneyEvent, Journeys,
    Link, LiveCap, LiveFile, PermissionMode, Slots, StopRun, System,
};
use busfactory_core::route::host::LiveSetup;
use busfactory_core::route::sched::{JourneyState, Status};
use busfactory_core::{Redactor, RunCost};
use busfactory_otel::{Destination, Exporter};
use busfactory_supervisor::cli::{bounded_env, discover};
use busfactory_supervisor::pty::{HookLine, PtyHost};
use busfactory_supervisor::{claude, Ending, Normalizer};
use busfactory_trace::{otel_cli, AttemptRef, Batch, PayloadPolicy, StoreLimits, TraceStore};
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use uuid::Uuid;

struct Links {
    dir: PathBuf,
    open: Mutex<BTreeMap<Uuid, JourneyLink>>,
}

impl Links {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Uuid, JourneyLink>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Link for Links {
    fn open(&self, cli: Uuid, caps: &[LiveCap], asked: mpsc::Sender<Asked>) -> io::Result<PathBuf> {
        let link = JourneyLink::open(&self.dir, cli, caps, asked)?;
        let config = link.mcp_config().to_owned();
        self.lock().insert(cli, link);
        Ok(config)
    }

    fn bind(&self, cli: Uuid, pid: u32) {
        if let Some(link) = self.lock().get(&cli) {
            link.bind(pid);
        }
    }

    fn close(&self, cli: Uuid) {
        self.lock().remove(&cli);
    }

    fn tools(&self, caps: &[LiveCap]) -> Vec<String> {
        busfactory_mcp::journey_tool_names(caps)
    }
}

const OTLP_QUEUE: usize = 16;
const OTLP_FLUSH: Duration = Duration::from_secs(5);

pub struct Otlp {
    exporter: Exporter,
    sent: Mutex<BTreeSet<Uuid>>,
}

impl Otlp {
    fn from_env() -> Option<Arc<Self>> {
        let destination = match Destination::from_env(|name| std::env::var(name).ok()) {
            Ok(found) => found?,
            Err(why) => {
                tracing::warn!("OTLP export is off: {why}");
                return None;
            }
        };
        Some(Arc::new(Self {
            exporter: Exporter::start(destination, OTLP_QUEUE, |line| tracing::warn!("{line}")),
            sent: Mutex::default(),
        }))
    }

    fn sent(&self) -> std::sync::MutexGuard<'_, BTreeSet<Uuid>> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn journey(&self, id: Uuid, journey: &Journey, redactor: &Redactor) {
        let rows = telemetry(id, journey, now_ms());
        if rows.is_empty() || !self.sent().insert(id) {
            return;
        }
        self.exporter
            .send(otel_cli::to_otlp(id, &journey.route, &rows, redactor));
    }

    pub fn finish(&self, journeys: &Journeys) {
        for (id, journey) in journeys.snapshot() {
            self.journey(id, &journey, &journeys.redactor);
        }
        if !self.exporter.flush(OTLP_FLUSH) {
            tracing::warn!(
                "OTLP export: not everything was sent within {} seconds",
                OTLP_FLUSH.as_secs()
            );
        }
    }
}

pub fn start(
    state: &Path,
    caps: Caps,
    redactor: &Redactor,
    run_cost: Option<Arc<RunCost>>,
) -> io::Result<(Arc<Journeys>, Option<Arc<Otlp>>)> {
    let dir = crate::journey_cmd::journeys_dir();
    let (lines, heard) = mpsc::channel(256);
    let mut host = PtyHost::new(std::env::current_exe()?, dir.with_file_name("ptys"));
    host.lines = Some(lines);
    let links = Links {
        dir: dir.clone(),
        open: Mutex::default(),
    };
    let mut journeys = Journeys::new(Arc::new(host), Arc::new(links), Slots::new(state)?, caps);
    journeys.redactor = redactor.clone();
    journeys.unattended = run_cost.is_some();
    journeys.run_cost = run_cost;
    let journeys = Arc::new(journeys);
    let otlp = Otlp::from_env();
    tokio::spawn(keep_records(
        journeys.clone(),
        otlp.clone(),
        heard,
        dir,
        state.to_owned(),
    ));
    Ok((journeys, otlp))
}

fn var(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

pub async fn claude() -> Result<(PathBuf, Vec<(OsString, OsString)>), String> {
    let dirs: Vec<PathBuf> = std::env::split_paths(&var("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    let mut env = bounded_env(std::env::vars_os(), &["COLORTERM", "SHELL"], &[])
        .map_err(|e| e.to_string())?;
    let path = std::env::join_paths(&dirs).map_err(|e| e.to_string())?;
    let wanted: [(OsString, OsString); 2] = [
        ("PATH".into(), path),
        ("TERM".into(), "xterm-256color".into()),
    ];
    for (name, value) in wanted {
        env.retain(|(k, _)| *k != name);
        env.push((name, value));
    }
    let found = discover(&dirs, "claude", &env).await;
    let exe = found
        .chosen
        .and_then(|at| found.candidates.get(at))
        .map(|c| c.path.clone())
        .ok_or_else(|| {
            let passed: Vec<String> = found
                .candidates
                .iter()
                .filter_map(|c| {
                    let why = c.verdict.as_ref().err()?;
                    Some(format!("{}: {why}", c.path.display()))
                })
                .collect();
            format!(
                "no claude program on the PATH can be used{}{}",
                if passed.is_empty() { "" } else { ": " },
                passed.join("; ")
            )
        })?;
    Ok((exe, env))
}

pub async fn setup(journeys: &Arc<Journeys>, cwd: &Path) -> Result<LiveSetup, String> {
    let (exe, env) = claude().await?;
    let home = var("HOME").map(PathBuf::from).unwrap_or_default();
    let claude_home = var("CLAUDE_CONFIG_DIR").map_or_else(|| home.join(".claude"), PathBuf::from);
    let claude_home = claude_home.canonicalize().unwrap_or(claude_home);
    let account = match home
        .canonicalize()
        .ok()
        .and_then(|h| Some(claude_home.strip_prefix(h).ok()?.to_owned()))
    {
        Some(rest) => Path::new("~").join(rest),
        None => claude_home.clone(),
    };
    Ok(LiveSetup {
        journeys: journeys.clone(),
        ground: Arc::new(System { claude_home }),
        run: StopRun {
            stop: String::new(),
            attempt: 1,
            prompt: String::new(),
            exe,
            cwd: cwd.canonicalize().map_err(|e| e.to_string())?,
            env,
            model: None,
            permission_mode: PermissionMode::Default,
            tools: None,
            denied_tools: Vec::new(),
            instructions: String::new(),
            caps: Vec::new(),
            account: account.to_string_lossy().into_owned(),
            writes: true,
            until: None,
            max_cost_usd: None,
            journey_max_cost_usd: None,
            run_max_cost_usd: None,
        },
    })
}

struct Traced {
    stop: String,
    norm: Normalizer,
    began: Instant,
    end: Option<CliEnd>,
}

struct Owned {
    file: Option<LiveFile>,
    traces: PathBuf,
    redactor: Redactor,
    trace: Option<TraceStore>,
    clis: BTreeMap<Uuid, Traced>,
    _operator: Option<Operator>,
}

impl Owned {
    fn put(&mut self, cli: Uuid, batch: impl FnOnce(&mut Normalizer) -> Batch) {
        let (Some(store), Some(traced)) = (&mut self.trace, self.clis.get_mut(&cli)) else {
            return;
        };
        if let Some(id) = store.last_id() {
            traced.norm.observe(id);
        }
        let batch = batch(&mut traced.norm);
        if let Err(e) = store.append(batch) {
            tracing::warn!("the trace of a live CLI is not written: {e}");
        }
    }

    fn finish(&mut self, cli: Uuid, status: &Status) {
        let Some(traced) = self.clis.get_mut(&cli) else {
            return;
        };
        let ending = match (status, traced.end.take()) {
            (Status::Cancelled, _) => Ending::Cancelled,
            (Status::Completed, _) => {
                traced.norm.stop_result(true);
                Ending::Exited(0)
            }
            (_, Some(CliEnd::Exited { code })) => Ending::Exited(code),
            (_, Some(CliEnd::Signalled { signal })) => Ending::Signalled(signal),
            _ => {
                traced.norm.stop_result(false);
                Ending::Exited(0)
            }
        };
        let wall = traced.began.elapsed();
        self.put(cli, |n| n.finish(ending, wall, SystemTime::now()));
        self.clis.remove(&cli);
    }

    fn hear(&mut self, event: &JourneyEvent) {
        match &event.change {
            Change::CliStarted {
                cli, stop, attempt, ..
            } => {
                if self.trace.is_none() {
                    let opened = TraceStore::open(
                        &self.traces,
                        self.redactor.clone(),
                        PayloadPolicy::MetadataOnly,
                        StoreLimits::default(),
                    );
                    match opened {
                        Ok((store, _)) => self.trace = Some(store),
                        Err(e) => tracing::warn!("journey {}: trace: {e}", event.journey),
                    }
                }
                let norm = Normalizer::new(AttemptRef {
                    journey_id: event.journey,
                    attempt_id: *cli,
                    parent_attempt_id: None,
                    provider_extension: claude::EXTENSION_ID.to_owned(),
                });
                self.clis.insert(
                    *cli,
                    Traced {
                        stop: stop.clone(),
                        norm,
                        began: Instant::now(),
                        end: None,
                    },
                );
                let info = json!({ "stop": stop, "try": attempt, "live": true });
                self.put(*cli, |n| n.start(SystemTime::now(), info));
            }
            Change::Cli {
                cli,
                event:
                    CliEvent::State {
                        state: CliState::Ended { end },
                    },
            } => {
                if let Some(traced) = self.clis.get_mut(cli) {
                    traced.end = Some(end.clone());
                }
            }
            Change::Stop { stop, status } if *status != Status::Running => {
                let over: Vec<Uuid> = self
                    .clis
                    .iter()
                    .filter(|(_, t)| t.stop == *stop)
                    .map(|(cli, _)| *cli)
                    .collect();
                for cli in over {
                    self.finish(cli, status);
                }
            }
            _ => {}
        }
        if self.clis.is_empty() {
            self.trace = None;
        }
    }
}

fn hear_line(owned: &mut BTreeMap<Uuid, Owned>, line: &HookLine) {
    if let Some(mine) = owned.values_mut().find(|o| o.clis.contains_key(&line.cli)) {
        mine.put(line.cli, |n| n.hook_line(&line.body, SystemTime::now()));
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn keep_records(
    journeys: Arc<Journeys>,
    otlp: Option<Arc<Otlp>>,
    mut lines: mpsc::Receiver<HookLine>,
    sockets: PathBuf,
    state: PathBuf,
) {
    let mut events = journeys.subscribe();
    let (stop, mut stops) = mpsc::channel::<Uuid>(8);
    let mut owned: BTreeMap<Uuid, Owned> = BTreeMap::new();
    let mut clock = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            event = events.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                let id = event.journey;
                while let Ok(line) = lines.try_recv() {
                    hear_line(&mut owned, &line);
                }
                if let Change::Started { route, .. } = &event.change {
                    if let Some(otlp) = &otlp {
                        otlp.sent().remove(&id);
                    }
                    let said = |what: &str, e: &dyn std::fmt::Display| {
                        tracing::warn!("journey {id}: {what}: {e}");
                    };
                    owned.insert(id, Owned {
                        file: LiveFile::own(&state.join("route-runs").join(id.to_string()))
                            .map_err(|e| said("live.json", &e))
                            .ok(),
                        traces: state.join("traces").join(id.to_string()),
                        redactor: journeys.redactor.clone(),
                        trace: None,
                        clis: BTreeMap::new(),
                        _operator: Operator::open(&sockets, id, route, stop.clone())
                            .map_err(|e| said("route stop", &e))
                            .ok(),
                    });
                }
                let Some(mine) = owned.get_mut(&id) else { continue };
                mine.hear(&event);
                let snapshot = journeys.snapshot();
                let Some(journey) = snapshot.get(&id) else { continue };
                let over = matches!(event.change, Change::State { state } if matches!(
                    state,
                    JourneyState::Completed | JourneyState::Failed | JourneyState::Cancelled | JourneyState::Interrupted
                ));
                if let Some(file) = &mut mine.file {
                    let at_once = matches!(
                        event.change,
                        Change::Held { .. }
                            | Change::Spent { .. }
                            | Change::Cli { event: CliEvent::Usage { .. }, .. }
                    );
                    let written = if over || at_once {
                        file.write_now(journey, now_ms())
                    } else {
                        file.write(journey, now_ms()).map(|_| ())
                    };
                    if let Err(e) = written {
                        tracing::warn!("journey {id}: live.json: {e}");
                    }
                }
                if over {
                    if let Some(otlp) = &otlp {
                        otlp.journey(id, journey, &journeys.redactor);
                    }
                    let left: Vec<Uuid> = mine.clis.keys().copied().collect();
                    for cli in left {
                        mine.finish(cli, &Status::Cancelled);
                    }
                    owned.remove(&id);
                }
            }
            Some(line) = lines.recv() => {
                hear_line(&mut owned, &line);
            }
            Some(journey) = stops.recv() => {
                let journeys = journeys.clone();
                tokio::spawn(async move { journeys.stop(journey).await });
            }
            _ = clock.tick() => {
                let snapshot = journeys.snapshot();
                for (id, mine) in &mut owned {
                    if let (Some(file), Some(journey)) = (&mut mine.file, snapshot.get(id)) {
                        let _ = file.write(journey, now_ms());
                    }
                }
            }
        }
    }
}
