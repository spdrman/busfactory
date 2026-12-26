//! The route scheduler's product host (#427): what `route run` drives. It walks a compiled plan with
//! the Jev route scheduler (#288) through the durable journal (#289), runs each stop the route scheduler
//! starts, and stops where a person is needed. The caller supplies the parts this crate cannot
//! have: the drivers, the account a stop runs under and the vendor CLI extension host (#286).
//!
//! A journey lives in `<root>/<journey id>/`: the pinned plan and journal `durable` writes, plus the task
//! input, each finished stop's summary and every driver handoff record, all owner-only. Approvals come
//! from `Route schedule::approve`, which only the person's command line fills, never a model's tool
//! input. One approval answers one request, so a stop that is run again asks again.
//!
//! Stops run one at a time even where the plan allows more, except that the attached stops a batch
//! starts together run side by side: the pool of attached sessions queues what the sessions
//! cannot hold, and its cap is the journey cap.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::cost_words::{stops_once, CostOf};
use super::driver_handoff::{self, Context, Decision, DriverTransfer, Party};
use super::durable::{peek, resume_command, DurableError, Input, Run};
use super::sched::{Action, EventKind, JourneyState, Outcome, RouteScheduler, Status};
use super::{
    compile, render, tail, Attempt, Ending, GateCall, GateVerdict, HostError, Report, Route,
    Runtime, Scope, StopHost, StopIsolation, StopOutcome, REASON_BYTES,
};
use crate::driver::DriverDef;
use crate::ids::{DriverName, ShiftId};
use crate::live::{
    self, Approvals, CliJournal, Ground, Journeys, Keep, PermissionMode, Restart, StopRun, ASKED,
    KEPT_LIMIT, OTHER_COSTS,
};
use crate::persist::fs::write_private;
use crate::run::{RunCost, ShiftStatus};
use crate::shown::for_a_shell;
use crate::Redactor;

/// One stop for a vendor CLI.
#[derive(Clone, Debug)]
pub struct VendorStop {
    pub journey_id: Uuid,
    pub dir: PathBuf,
    pub key: String,
    pub runtime: Runtime,
    pub prompt: String,
    /// The driver definition's model, as written.
    pub model: String,
    /// The native subagents this stop launches, as (name, description, prompt).
    pub drivers: Vec<(String, String, String)>,
}

/// What the scheduled path needs from the program around it.
#[async_trait::async_trait]
pub trait RoutePort: Send + Sync {
    /// The driver definitions the plan is compiled against.
    fn drivers(&self) -> IndexMap<DriverName, DriverDef>;

    /// The project directory a journey is started in. It is kept with the journey, so a screen in
    /// another project does not take the journey for its own (#518).
    fn project(&self) -> Option<PathBuf> {
        None
    }

    /// The provider and account a `busfactory` stop of `driver` runs under. The route scheduler uses it to
    /// decide on OpenRouter approval and on consent for a driver handoff.
    fn account(&self, driver: &DriverName, lead: ShiftId) -> (String, String);

    fn project_entries(&self) -> usize {
        live::PROJECT_ENTRIES
    }

    fn pinned_plan(&self, _journey: Uuid) -> Option<Value> {
        None
    }

    fn max_cost_usd(&self) -> Option<f64> {
        None
    }

    fn run_cost(&self) -> Option<Arc<RunCost>> {
        None
    }

    fn note(&self, _text: &str) {}

    async fn live(&self) -> Result<LiveSetup, String> {
        Err("this program has no terminal host for live CLIs".to_owned())
    }

    /// Runs a vendor CLI stop through its installed extension.
    async fn vendor(
        &self,
        stop: VendorStop,
        cancel: &CancellationToken,
    ) -> Result<StopOutcome, HostError>;
}

#[derive(Clone)]
pub struct LiveSetup {
    pub journeys: Arc<Journeys>,
    pub ground: Arc<dyn Ground>,
    pub run: StopRun,
}

struct LiveEnd(Option<(Arc<Journeys>, Uuid)>);

impl LiveEnd {
    fn finish(&mut self, state: JourneyState) {
        if let Some((journeys, id)) = self.0.take() {
            journeys.finish(id, state);
        }
    }
}

impl Drop for LiveEnd {
    fn drop(&mut self) {
        self.finish(JourneyState::Interrupted);
    }
}

/// What the person said on the command line, for the one journey of the route they named. A model
/// calling the `route` tool gets the default: nothing approved, no vendor CLI.
#[derive(Debug, Default)]
pub struct Grants {
    /// The route named on the command line; empty when none was.
    pub route: String,
    /// The stop keys the person approved, once for each time the key is listed.
    pub approve: Vec<String>,
    /// The person's answers for stops that may or may not have happened: (stop, applied).
    pub reconcile: Vec<(String, bool)>,
    /// An earlier journey to carry on instead of starting a new one.
    pub resume: Option<Uuid>,
    /// Run at most this many stops at once, below the route's own limit (`--max-parallel`).
    pub max_parallel: Option<u32>,
    pub headless: bool,
    pub carry_on: bool,
}

/// How a session runs routes on the route scheduler.
pub struct RouteSchedule {
    /// Where journeys are kept.
    pub root: PathBuf,
    /// What the command line granted, used up by the first journey of the route it names (`take`).
    /// A resume from a session is not kept here: its grant is the journal's own, handed to that run.
    pub grants: Mutex<Option<Grants>>,
    /// Who gave the approvals and answers.
    pub by: String,
    pub redactor: Redactor,
    pub port: Arc<dyn RoutePort>,
}

impl RouteSchedule {
    /// The command line's grants if they are for `route`, used up. With `resume` false a grant
    /// that carries on an earlier journey stays where it is, so a start that is not that resume cannot
    /// take it; none left means the default grants.
    pub fn take(&self, route: &str, resume: bool) -> Grants {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|g| g.route == route && (resume || g.resume.is_none()))
            .unwrap_or_default()
    }
}

/// Why the scheduled path cannot run `wf`, if it cannot. Nothing is started then.
pub fn unhosted(wf: &Route) -> Option<String> {
    let why = if wf.stops.iter().any(|s| s.runtime == Runtime::OpenRouter) {
        "the openrouter runtime, which has no host yet"
    } else if wf
        .stops
        .iter()
        .any(|s| s.isolation != StopIsolation::None && s.runtime != Runtime::Busfactory)
    {
        "isolation on a vendor CLI stop, which has no host yet"
    } else {
        return None;
    };
    Some(format!("route {} uses {why}; nothing was started", wf.name))
}

/// The journey id, the route's input and the route's name of a journey in `root`, for a resume.
pub fn saved(root: &std::path::Path, journey_id: Uuid) -> Result<(String, String), String> {
    saved_with_plan(root, journey_id).map(|(name, input, _)| (name, input))
}

/// `saved` and the plan the journey was pinned to, read once.
#[derive(Clone)]
pub struct Staged {
    pub found: crate::route::Found,
    pub input: String,
    pub plan: Option<(Uuid, Value)>,
}

tokio::task_local! {
    pub static STAGED: Staged;
}

pub fn staged_plan(journey: Uuid) -> Option<Value> {
    STAGED
        .try_with(|s| s.plan.clone())
        .ok()
        .flatten()
        .filter(|(id, _)| *id == journey)
        .map(|(_, plan)| plan)
}

pub fn saved_with_plan(
    root: &std::path::Path,
    journey_id: Uuid,
) -> Result<(String, String, Value), String> {
    let dir = root.join(journey_id.to_string());
    let read = |file: &str| {
        std::fs::read_to_string(dir.join(file))
            .map_err(|e| format!("journey {journey_id}: {}: {e}", dir.join(file).display()))
    };
    let plan: Value = serde_json::from_str(&read("plan.json")?)
        .map_err(|e| format!("journey {journey_id}: plan.json: {e}"))?;
    let name = plan["route"]["name"]
        .as_str()
        .ok_or_else(|| format!("journey {journey_id}: the plan names no route"))?;
    let name = name.to_owned();
    Ok((name, read("input.txt")?, plan))
}

#[derive(Clone, Debug, Default)]
pub struct CostSoFar {
    pub stops_once: Option<String>,
    pub known_usd: f64,
    pub stop_limits: Vec<(String, f64)>,
    pub spent: Option<BTreeMap<String, f64>>,
    pub other_usd: f64,
    pub other_unknown: bool,
    pub run_limit: Option<f64>,
    pub refused: Option<String>,
}

fn cost_so_far(
    dir: &Path,
    plan: &Value,
    sched: &RouteScheduler,
    (id, route): (Uuid, &str),
    (project, input): (&str, &str),
    more: Option<f64>,
) -> CostSoFar {
    let stops = plan["stops"].as_array().into_iter().flatten();
    let lives: Vec<(&str, &Value)> = stops
        .filter(|stop| stop["live"] == true)
        .filter_map(|stop| Some((stop["key"].as_str()?, stop)))
        .collect();
    let began: Vec<(String, Status)> = lives
        .iter()
        .filter(|(key, _)| sched.attempts(key) > 0)
        .filter_map(|(key, _)| Some(((*key).to_owned(), sched.status(key)?.clone())))
        .collect();
    let stop_limits: Vec<(String, f64)> = lives
        .iter()
        .filter_map(|(key, stop)| {
            let usd = stop["invocation"]["max_cost_usd"].as_f64()?;
            Some(((*key).to_owned(), usd))
        })
        .collect();
    let found = live::spent(dir, &began);
    let known_usd = found.live.values().sum::<f64>() + found.other_usd;
    let kept = match std::fs::read_to_string(dir.join(KEPT_LIMIT)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{KEPT_LIMIT} cannot be read: {e}")),
        Ok(text) => match text.trim().parse::<f64>() {
            Ok(usd) if usd >= 0.0 => Ok(Some(usd)),
            _ => Err(format!("{KEPT_LIMIT} is damaged")),
        },
    };
    let more = more.map(|more| known_usd + more);
    let kept_usd = kept.as_ref().ok().copied().flatten();
    let run_limit = kept_usd.into_iter().chain(more).reduce(f64::min);
    let own = plan["live"]["max_cost_usd"].as_f64();
    let limit = own.into_iter().chain(run_limit).reduce(f64::min);
    let limited = limit.is_some() || !stop_limits.is_empty();
    let unknown = [
        kept.as_ref().err(),
        found.live_unknown.as_ref().filter(|_| limited),
        found.other_unknown.as_ref().filter(|_| run_limit.is_some()),
    ];
    let refused = unknown.into_iter().flatten().next().map(|why| {
        let discard = if lives.is_empty() {
            "Start the route anew"
        } else {
            "Discard it with d in its tab, and start the route anew"
        };
        format!(
            "journey {id} of route {route} has a limit on its cost, and what it spent so far is not known ({why}), so it does not go on. {discard}: busfactory route run {route} --cwd {} -- {}",
            for_a_shell(project),
            for_a_shell(input)
        )
    });
    CostSoFar {
        stops_once: limit.map(|usd| stops_once(&format!("~${usd:.2}"), &CostOf::LiveOnly(plan))),
        known_usd,
        stop_limits,
        other_usd: found.other_usd,
        other_unknown: found.other_unknown.is_some(),
        spent: found.live_unknown.is_none().then_some(found.live),
        run_limit,
        refused,
    }
}

pub fn cost_of_left(root: &Path, id: Uuid) -> Option<CostSoFar> {
    let dir = root.join(id.to_string());
    let (route, input) = saved(root, id).ok()?;
    let plan: Value = serde_json::from_slice(&std::fs::read(dir.join("plan.json")).ok()?).ok()?;
    let project = std::fs::read_to_string(dir.join("project.txt")).ok()?;
    let found = peek(root, id).ok()?;
    let mut cost = cost_so_far(
        &dir,
        &plan,
        &found.route_scheduler,
        (id, &route),
        (&project, &input),
        None,
    );
    if let Some(why) = went_headless(root, id) {
        (cost.stops_once, cost.refused) = (None, cost.refused.or(Some(why)));
    }
    Some(cost)
}

pub fn who_goes_on(root: &Path, id: Uuid) -> String {
    let command = resume_command(root, id);
    let held: Vec<&str> = command
        .split(" --approve ")
        .skip(1)
        .filter_map(|rest| rest.split(' ').next())
        .collect();
    match held[..] {
        [] => format!("Go on with it with {command}"),
        [stop] => format!("Stop {stop} needs a person at a keyboard: {command}"),
        _ => format!(
            "Stops {} need a person at a keyboard: {command}",
            held.join(", ")
        ),
    }
}

pub fn went_headless(root: &Path, id: Uuid) -> Option<String> {
    if !root.join(id.to_string()).join("headless").exists() {
        return None;
    }
    let state = peek(root, id)
        .ok()
        .map(|found| found.route_scheduler.state());
    Some(match state {
        Some(state @ (JourneyState::Completed | JourneyState::Failed | JourneyState::Cancelled)) => {
            let state = json!(state);
            let state = state.as_str().unwrap_or_default();
            format!("journey {id} went on headless and is {state}, so nothing is left to go on with")
        }
        _ => format!(
            "journey {id} went on headless, and the terminal UI does not count what headless stops cost, so it does not go on here. {}",
            who_goes_on(root, id)
        ),
    })
}

/// How a scheduled journey ended, or where it stopped.
#[derive(Debug)]
pub struct Scheduled {
    pub journey_id: Uuid,
    pub state: JourneyState,
    pub held: Option<String>,
    pub report: Report,
}

impl Scheduled {
    /// The report the lead reads, then the journey's id and state.
    pub fn text(&self, wf: &Route) -> String {
        let state = json!(self.state);
        format!(
            "{}\n\nrun {} ({})",
            self.report.text(wf),
            self.journey_id,
            state.as_str().unwrap_or_default()
        )
    }
}

const RESTARTED: &str = "restart:vendor_session";

/// Runs `wf` (read from `source`) on the route scheduler under `grants`. `stops` runs the `busfactory` stops
/// and the gates.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    wf: &Route,
    source: &str,
    input: &str,
    schedule: &RouteSchedule,
    stops: &dyn StopHost,
    lead: ShiftId,
    cancel: &CancellationToken,
    grants: Grants,
) -> Result<Scheduled, String> {
    if let Some(why) = unhosted(wf) {
        return Err(why);
    }
    let drivers = schedule.port.drivers();
    let plan = compile::compile(wf, source, &drivers, &schedule.redactor).map_err(|problems| {
        let why: Vec<&str> = problems.iter().map(|p| p.message.as_str()).collect();
        format!("route {}: {}", wf.name, why.join("; "))
    })?;
    let mut approvals = Approvals::in_state(schedule.root.parent().unwrap_or(&schedule.root));
    approvals.entries = schedule.port.project_entries();
    let mut approval = (None, String::new());
    if live::needs_approval(&plan) {
        let project = schedule.port.project().ok_or_else(|| {
            format!(
                "route {} has live stops and this session has no project, so no approval can apply; nothing was started",
                wf.name
            )
        })?;
        approvals
            .check(&project, &plan)
            .and_then(|()| approvals.digests(&project, &plan))
            .map(|found| approval = found)
            .map_err(|why| why.refusal(&wf.name, &project))?;
    }
    let marked = |id: Uuid| schedule.root.join(id.to_string()).join("headless").exists();
    let headless = grants.headless || grants.resume.is_some_and(marked);
    let is_live = |i: usize| wf.stops[i].live && !headless;
    let setup = if (0..wf.stops.len()).any(is_live) {
        Some(schedule.port.live().await.map_err(|why| {
            format!(
                "route {} has live stops and no live CLI can start here ({why}); nothing was started. busfactory route run --headless {} runs them as headless children",
                wf.name, wf.name
            )
        })?)
    } else {
        None
    };
    let says = |e: DurableError| format!("route {}: {e}", wf.name);
    let io = |e: std::io::Error| format!("route {}: {e}", wf.name);
    let mut plans = Vec::new();
    let more = schedule.port.max_cost_usd();
    let mut cost = CostSoFar {
        run_limit: more,
        ..CostSoFar::default()
    };
    let mut journey = match grants.resume {
        Some(id) => {
            let pinned = match schedule.port.pinned_plan(id).or_else(|| staged_plan(id)) {
                Some(pinned) => pinned,
                None => {
                    let file = schedule.root.join(id.to_string()).join("plan.json");
                    serde_json::from_slice(&std::fs::read(&file).map_err(io)?)
                        .map_err(|e| format!("journey {id}: plan.json: {e}"))?
                }
            };
            if pinned["plan_hash"] != plan["plan_hash"] {
                return Err(format!(
                    "journey {id}: route {} or its drivers changed since it was planned, so it is not carried on",
                    wf.name
                ));
            }
            let mut journey = Run::open(&schedule.root, id).map_err(says)?;
            if journey.route_scheduler().plan_hash()
                != pinned["plan_hash"].as_str().unwrap_or_default()
            {
                return Err(format!(
                    "journey {id}: its plan changed on disk after it was compared, so it is not carried on"
                ));
            }
            let known =
                live::journal_path(&schedule.root.join(id.to_string()), journey.attempt_id());
            let known = known.exists();
            let project = schedule.port.project().unwrap_or_default();
            cost = cost_so_far(
                &schedule.root.join(id.to_string()),
                &plan,
                journey.route_scheduler(),
                (id, &wf.name),
                (&project.to_string_lossy(), input),
                more,
            );
            if let Some(why) = cost.refused {
                return Err(why);
            }
            let yes = grants.carry_on || !grants.approve.is_empty() || !grants.reconcile.is_empty();
            if let (Some(setup), true) = (&setup, yes) {
                let restart = Restart {
                    dir: &schedule.root.join(id.to_string()),
                    attempt: journey.attempt_id(),
                    ground: setup.ground.as_ref(),
                    yes,
                    approved: approval.0.as_deref(),
                    digest: &approval.1,
                    resend: &BTreeSet::new(),
                };
                let sched = journey.route_scheduler();
                plans = live::resume(&restart)
                    .await
                    .map_err(|e| format!("route {}: {e}", wf.name))?;
                plans.retain(|p| {
                    let open = match sched.status(&p.stop) {
                        Some(Status::Interrupted | Status::RequiresReconciliation) => true,
                        Some(Status::WaitingApproval) => {
                            sched.pending(&p.stop).iter().any(|h| h == RESTARTED)
                        }
                        _ => false,
                    };
                    open && p.attempt == sched.attempts(&p.stop)
                });
            }
            journey.apply(Input::Resume).map_err(says)?;
            if known && setup.is_some() {
                let sched = journey.route_scheduler();
                let asked: Vec<String> = sched
                    .stops()
                    .filter(|(key, status)| {
                        **status == Status::RequiresReconciliation
                            && wf.index(key).is_some_and(is_live)
                            && (grants.carry_on || grants.approve.iter().any(|a| a == key))
                    })
                    .map(|(key, _)| key.to_owned())
                    .collect();
                for stop in asked {
                    journey
                        .apply(Input::Reconcile {
                            stop,
                            applied: false,
                            by: schedule.by.clone(),
                        })
                        .map_err(says)?;
                }
            }
            journey
        }
        None => Run::create(&schedule.root, &plan).map_err(says)?,
    };
    if let Some(n) = grants.max_parallel {
        journey.apply(Input::CapParallel { n }).map_err(says)?;
    }
    let dir = schedule.root.join(journey.journey_id().to_string());
    // Which process is on the journey, so whoever started it can tell it is this one (#312).
    write_private(dir.join("pid"), std::process::id().to_string()).map_err(io)?;
    let (limit, before) = (cost.run_limit, cost.known_usd);
    if let Some(limit) = limit {
        write_private(dir.join(KEPT_LIMIT), format!("{limit}\n")).map_err(io)?;
    }
    let costs = dir.join(OTHER_COSTS);
    if !costs.exists() {
        write_private(&costs, b"").map_err(io)?;
    }
    let run_cost = schedule.port.run_cost();
    if let Some(run) = &run_cost {
        run.keep_in(costs);
        if let Some(limit) = limit {
            run.allow_only(limit, before);
            let of = CostOf::Run {
                plan: &plan,
                headless,
            };
            let mut says = stops_once(&format!("~${limit:.2}"), &of);
            if before > 0.0 {
                says.push_str(&format!(" ~${before:.2} was spent before this run."));
            }
            schedule.port.note(&format!("route {}: {says}", wf.name));
        }
    }
    if grants.resume.is_none() {
        // Redacted like everything else that is kept; a resumed journey reads this copy.
        let kept = schedule.redactor.redact(input);
        write_private(dir.join("input.txt"), kept.as_bytes()).map_err(io)?;
    }
    if headless && wf.stops.iter().any(|s| s.live) {
        write_private(dir.join("headless"), b"").map_err(io)?;
    }
    if let Some(project) = schedule.port.project().and_then(|p| p.canonicalize().ok()) {
        write_private(
            dir.join("project.txt"),
            project.to_string_lossy().as_bytes(),
        )
        .map_err(io)?;
    }
    for (stop, applied) in &grants.reconcile {
        journey
            .apply(Input::Reconcile {
                stop: stop.clone(),
                applied: *applied,
                by: schedule.by.clone(),
            })
            .map_err(says)?;
    }

    // The stops the route scheduler holds, by key, with their place in the file.
    let scheduled: Vec<(String, usize)> = journey
        .route_scheduler()
        .stops()
        .filter_map(|(k, _)| wf.index(k).map(|i| (k.to_owned(), i)))
        .collect();
    let live_of: BTreeMap<String, StopRun> = setup
        .iter()
        .flat_map(|setup| {
            scheduled.iter().filter(|(_, i)| is_live(*i)).map(|(k, i)| {
                let config = wf.live.clone().unwrap_or_default();
                let held = &plan["stops"][*i]["invocation"];
                let list = |key: &str| -> Vec<String> {
                    let all = held[key].as_array().into_iter().flatten();
                    all.filter_map(|t| t.as_str().map(str::to_owned)).collect()
                };
                let tools = list("tools");
                let run = StopRun {
                    stop: k.clone(),
                    model: held["model"].as_str().map(str::to_owned),
                    permission_mode: serde_json::from_value(held["permission_mode"].clone())
                        .unwrap_or(PermissionMode::Plan),
                    writes: tools
                        .iter()
                        .any(|t| !["Read", "Glob", "Grep", "WebFetch"].contains(&t.as_str())),
                    tools: Some(tools),
                    denied_tools: list("denied_tools"),
                    instructions: held["instructions"].as_str().unwrap_or_default().to_owned(),
                    caps: config.mcp,
                    max_cost_usd: held["max_cost_usd"].as_f64(),
                    journey_max_cost_usd: config.max_cost_usd,
                    run_max_cost_usd: limit,
                    ..setup.run.clone()
                };
                (k.clone(), run)
            })
        })
        .collect();
    let mut live_end = LiveEnd(None);
    if let Some(setup) = &setup {
        let project = schedule.port.project().unwrap_or_default();
        let id = journey.journey_id();
        let spent = cost.spent.clone().unwrap_or_default();
        let begun = setup.journeys.begin(id, &wf.name, &project, spent);
        if begun.is_err() && grants.resume.is_none() {
            let by = schedule.by.clone();
            journey.apply(Input::Cancel { by }).map_err(says)?;
        }
        begun.map_err(|refused| format!("route {}: {refused}", wf.name))?;
        live_end.0 = Some((setup.journeys.clone(), id));
        let kept = CliJournal::open(&dir, journey.attempt_id()).map_err(io)?;
        setup.journeys.keep(
            id,
            Keep {
                dir: dir.clone(),
                journal: kept,
                plans,
            },
        );
    }
    let party = |i: usize| {
        let stop = &wf.stops[i];
        let (provider, account) = if stop.runtime == Runtime::Busfactory {
            schedule.port.account(&stop.driver, lead)
        } else {
            let p = driver_handoff::provider_of(stop.runtime).unwrap_or(stop.runtime.as_str());
            (p.to_owned(), "vendor-cli".to_owned())
        };
        Party {
            stop: wf.key(i).to_owned(),
            runtime: stop.runtime,
            provider,
            account,
        }
    };
    // Every stop's account is known before anything is decided. A vendor CLI's is its own sign-in,
    // which busfactory never reads, so it is one name per vendor.
    for (key, i) in &scheduled {
        let p = party(*i);
        journey
            .apply(Input::SetAccount {
                stop: key.clone(),
                provider: p.provider,
                account: p.account,
            })
            .map_err(says)?;
    }

    // Summaries by every name a template may use, and what an earlier process finished.
    let mut summaries: BTreeMap<String, String> = BTreeMap::new();
    let remember = |summaries: &mut BTreeMap<String, String>, i: usize, text: &str| {
        let s = &wf.stops[i];
        summaries.insert(s.driver.to_string(), text.to_owned());
        if let Some(id) = &s.id {
            summaries.insert(id.to_string(), text.to_owned());
        }
        summaries.insert(s.key.clone(), text.to_owned());
    };
    for (key, i) in &scheduled {
        if let Ok(text) = std::fs::read_to_string(dir.join(format!("out-{key}.txt"))) {
            remember(&mut summaries, *i, &text);
        }
    }

    let prompt_for =
        |i: usize, summaries: &BTreeMap<String, String>, note: &Option<(String, usize)>| {
            let prev = wf
                .source(i, "prev.summary")
                .and_then(|j| summaries.get(wf.key(j)));
            let mut prompt = render(
                &wf.stops[i].prompt,
                &Scope {
                    input,
                    prev: prev.map(String::as_str),
                    stops: summaries,
                },
            );
            if let Some((why, _)) = note {
                prompt.push_str(&format!("\n\nThe previous attempt did not pass: {why}"));
            }
            prompt
        };
    let mut approve = grants.approve.clone();
    let mut attempts: Vec<Attempt> = Vec::new();
    // Why the last attempt failed, and the stop whose re-journey ends the note.
    let mut note: Option<(String, usize)> = None;
    // Driver handoffs a person agreed to and that have not been delivered: (to, from).
    let mut consented: BTreeSet<(String, String)> = BTreeSet::new();
    let mut stopped: Option<(usize, String)> = None;
    let started = Instant::now();
    let mut cancelled = false;
    let mut held_back: Option<(usize, Vec<String>, String)> = None;
    let fits = || {
        let project = schedule.port.project().unwrap_or_default();
        approvals
            .check(&project, &plan)
            .map_err(|why| why.asks(&wf.name, &project))
    };
    let unattended = setup.as_ref().filter(|s| s.journeys.unattended);
    'journey: loop {
        journey
            .apply(Input::Elapsed {
                seconds: started.elapsed().as_secs(),
            })
            .map_err(says)?;
        if let Some(setup) = unattended {
            let next = journey.route_scheduler().clone().advance();
            let next = next.into_iter().find_map(|a| match a {
                Action::Start { stop, .. } if live_of.contains_key(&stop) => Some(stop),
                _ => None,
            });
            if let Some((stop, why)) = next.and_then(|stop| Some((stop, fits().err()?))) {
                let id = journey.journey_id();
                setup.journeys.hold(id, &stop, Some(why.clone()));
                held_back = Some((wf.index(&stop).map_or(1, |i| i + 1), vec![stop], why));
                break;
            }
        }
        let actions = journey.apply(Input::Advance).map_err(says)?;
        let mut tries: BTreeMap<String, u32> = BTreeMap::new();
        let starting: Vec<String> = actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Start { stop, attempt, .. } => {
                    tries.insert(stop.clone(), attempt);
                    Some(stop)
                }
                Action::Stop { .. } => None,
            })
            .collect();
        if starting.is_empty() {
            let mut granted = false;
            for (key, _) in &scheduled {
                if journey.route_scheduler().status(key) != Some(&Status::WaitingApproval) {
                    continue;
                }
                let named = approve.iter().position(|a| a == key);
                let goes_on = grants.carry_on
                    && live_of.contains_key(key)
                    && journey.route_scheduler().pending(key) == [RESTARTED];
                if named.is_none() && !goes_on {
                    continue;
                }
                if let Some(at) = named {
                    approve.remove(at);
                }
                for hold in journey.route_scheduler().pending(key) {
                    if let Some((from, to)) = hold
                        .strip_prefix(driver_handoff::HOLD_PREFIX)
                        .and_then(|e| e.split_once("->"))
                    {
                        consented.insert((to.to_owned(), from.to_owned()));
                    }
                }
                journey
                    .apply(Input::Approve {
                        stop: key.clone(),
                        by: schedule.by.clone(),
                    })
                    .map_err(says)?;
                granted = true;
            }
            if granted {
                continue;
            }
            break;
        }
        // The attached stops this batch starts run side by side; the pool queues what its sessions
        // cannot hold. Their prompts are rendered from what is known now, as they would be one by one.
        let mut attached_ran: BTreeMap<String, Result<StopOutcome, HostError>> = BTreeMap::new();
        {
            /// A stop handed to `StopHost::run_attached`, still running.
            type Ran<'a> = std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<StopOutcome, HostError>> + Send + 'a>,
            >;
            let batch: Vec<(String, usize)> = starting
                .iter()
                .filter_map(|k| Some((k.clone(), wf.index(k)?)))
                .filter(|(k, i)| {
                    wf.stops[*i].runtime == Runtime::Attached || live_of.contains_key(k)
                })
                .collect();
            let jid = journey.journey_id();
            let mut futs: Vec<Ran<'_>> = batch
                .iter()
                .map(|(key, i)| {
                    let stop = &wf.stops[*i];
                    let prompt = prompt_for(*i, &summaries, &note);
                    if let (Some(live), Some(setup)) = (live_of.get(key), &setup) {
                        let wall = wf.limits.as_ref().and_then(|l| l.max_wall_seconds);
                        let run = StopRun {
                            attempt: tries.get(key).copied().unwrap_or(1),
                            prompt,
                            until: wall.map(|s| {
                                tokio::time::Instant::from_std(started)
                                    + Duration::from_secs(u64::from(s))
                            }),
                            ..live.clone()
                        };
                        let ran: Ran<'_> =
                            Box::pin(setup.journeys.run_stop(jid, run, cancel, &fits));
                        return ran;
                    }
                    let ran: Ran<'_> = Box::pin(async move {
                        stops
                            .run_attached(
                                &stop.driver,
                                &stop.key,
                                stop.attach_to.as_deref(),
                                prompt,
                            )
                            .await
                    });
                    ran
                })
                .collect();
            let mut ended: Vec<Option<Result<StopOutcome, HostError>>> =
                futs.iter().map(|_| None).collect();
            std::future::poll_fn(|cx| {
                let mut waiting = false;
                for (f, out) in futs
                    .iter_mut()
                    .zip(ended.iter_mut())
                    .filter(|(_, o)| o.is_none())
                {
                    match std::future::Future::poll(f.as_mut(), cx) {
                        std::task::Poll::Ready(v) => *out = Some(v),
                        std::task::Poll::Pending => waiting = true,
                    }
                }
                if waiting {
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
            for ((key, _), out) in batch.into_iter().zip(ended) {
                attached_ran.extend(out.map(|o| (key, o)));
            }
        }
        for key in starting {
            let Some(i) = wf.index(&key) else { continue };
            let stop = &wf.stops[i];
            for (_, from) in consented.clone().iter().filter(|(to, _)| *to == key) {
                let Some(j) = wf.index(from) else { continue };
                let bytes = summaries
                    .get(from)
                    .cloned()
                    .unwrap_or_default()
                    .into_bytes();
                let transfer = DriverTransfer {
                    context: Context {
                        journey_id: journey.journey_id().to_string(),
                        plan_hash: journey.route_scheduler().plan_hash().to_owned(),
                        from: party(j),
                        to: party(i),
                    },
                    items: vec![driver_handoff::item(from, "stop_output", &bytes)],
                };
                let shown = driver_handoff::preview_sha256(&driver_handoff::preview(&transfer));
                let now = transfer.context.clone();
                let id = Uuid::now_v7().to_string();
                let at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let by = Decision::Granted { by: &schedule.by };
                let record = driver_handoff::record(transfer, by, &shown, &id, at)
                    .map_err(|e| format!("driver_handoff {from} -> {key}: {e}"))?;
                journey
                    .deliver(&record, &now, vec![(from.clone(), bytes)])
                    .map_err(says)?;
                write_private(
                    dir.join(format!("driver_handoff-{id}.json")),
                    serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?,
                )
                .map_err(io)?;
                consented.remove(&(key.clone(), from.clone()));
            }

            let prompt = prompt_for(i, &summaries, &note);
            let mut attempt = Attempt {
                stop: i + 1,
                driver: stop.driver.clone(),
                status: None,
                wrapped: String::new(),
                failure: None,
            };
            let ran = match stop.runtime {
                _ if live_of.contains_key(&key) => attached_ran.remove(&key).unwrap_or_else(|| {
                    Err(HostError::Failed("the live stop was not started".into()))
                }),
                // The keyboard's accept of the session is the person's yes to an attached stop.
                Runtime::Attached => attached_ran.remove(&key).unwrap_or_else(|| {
                    Err(HostError::Failed(
                        "the attached stop was not started".into(),
                    ))
                }),
                runtime if runtime != Runtime::Busfactory && grants.route.is_empty() => {
                    Err(HostError::Failed(format!(
                        "a {} stop runs only from `busfactory route run`",
                        runtime.as_str()
                    )))
                }
                Runtime::Busfactory => {
                    if run_cost.is_none() {
                        live::keep_cost(&dir, &format!("{key} {ASKED}")).map_err(io)?;
                    }
                    let model = stop.model.as_deref();
                    let ran = if stop.isolation == StopIsolation::GitWorktree {
                        stops.run_isolated(&stop.driver, model, prompt).await
                    } else {
                        stops.run(&stop.driver, model, prompt).await
                    };
                    let cost = ran.as_ref().ok().and_then(|out| out.cost_usd);
                    if let (None, Some(usd)) = (&run_cost, cost) {
                        live::keep_cost(&dir, &format!("{key} {usd}")).map_err(io)?;
                    }
                    ran
                }
                runtime => {
                    let natives = compile::native_drivers(wf, &drivers, i)
                        .into_iter()
                        .map(|(name, a)| {
                            let text = |k: &str| a[k].as_str().unwrap_or_default().to_owned();
                            (name, text("description"), text("prompt"))
                        })
                        .collect();
                    let vendor = VendorStop {
                        journey_id: journey.journey_id(),
                        dir: dir.clone(),
                        key: key.clone(),
                        runtime,
                        prompt,
                        model: plan["drivers"][stop.driver.as_str()]["model"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        drivers: natives,
                    };
                    schedule.port.vendor(vendor, cancel).await
                }
            };
            let mut valid = true;
            let mut retryable = true;
            let failure = match ran {
                Err(HostError::Cancelled) => {
                    cancelled = true;
                    Some("cancelled".to_owned())
                }
                Err(HostError::Stop(why))
                    if unattended.is_some_and(|s| s.journeys.holds(journey.journey_id(), &key)) =>
                {
                    let (_, keys, last) =
                        held_back.get_or_insert_with(|| (i + 1, Vec::new(), String::new()));
                    keys.push(key);
                    *last = why;
                    continue;
                }
                Err(HostError::Stop(reason)) if live_of.contains_key(&key) => {
                    retryable = false;
                    Some(reason)
                }
                Err(HostError::Stop(reason)) => {
                    cancelled = true;
                    stopped = Some((i + 1, reason.clone()));
                    Some(reason)
                }
                Err(HostError::Failed(reason)) => Some(reason),
                Ok(out) => {
                    attempt.status = Some(out.status);
                    attempt.wrapped.clone_from(&out.wrapped);
                    remember(&mut summaries, i, &out.summary);
                    let kept = schedule.redactor.redact(&out.summary);
                    write_private(dir.join(format!("out-{key}.txt")), kept.as_bytes())
                        .map_err(io)?;
                    valid = stop.output != super::Output::Json
                        || serde_json::from_str::<Value>(out.summary.trim()).is_ok();
                    if out.status == ShiftStatus::Cancelled {
                        cancelled = true;
                        Some("cancelled".to_owned())
                    } else if out.status != ShiftStatus::Completed {
                        let detail = out
                            .error
                            .as_deref()
                            .unwrap_or(tail(&out.summary, REASON_BYTES));
                        let status = out.status.as_value();
                        Some(format!("{} ended {status}: {detail}", stop.driver))
                    } else if let Some(command) = &stop.gate {
                        let call = GateCall {
                            route: &wf.name,
                            stop: i + 1,
                            driver: &stop.driver,
                            input,
                            outcome: &out,
                        };
                        match stops.gate(command, &call).await {
                            Ok(GateVerdict::Pass) => None,
                            Ok(GateVerdict::Block(why)) => Some(format!("gate blocked: {why}")),
                            Err(HostError::Cancelled) => {
                                cancelled = true;
                                Some("cancelled".to_owned())
                            }
                            Err(HostError::Stop(why) | HostError::Failed(why)) => {
                                Some(format!("gate could not run: {why}"))
                            }
                        }
                    } else {
                        None
                    }
                }
            };
            attempt.failure.clone_from(&failure);
            attempts.push(attempt);
            if cancelled {
                journey
                    .apply(Input::Cancel {
                        by: schedule.by.clone(),
                    })
                    .map_err(says)?;
                break 'journey;
            }
            let outcome = match &failure {
                None => {
                    if note.as_ref().is_some_and(|(_, last)| i >= *last) {
                        note = None;
                    }
                    stopped = None;
                    Outcome::Completed {
                        artifact_valid: valid,
                    }
                }
                Some(why) => {
                    note = Some((tail(why, REASON_BYTES).to_owned(), i));
                    stopped = Some((i + 1, why.clone()));
                    Outcome::Failed {
                        retryable,
                        reason: schedule.redactor.redact(why).into_owned(),
                    }
                }
            };
            journey
                .apply(Input::Report { stop: key, outcome })
                .map_err(says)?;
        }
        if held_back.is_some() {
            break;
        }
    }

    let sched = journey.route_scheduler();
    let state = if held_back.is_some() && !cancelled {
        JourneyState::Interrupted
    } else {
        sched.state()
    };
    let held = held_back.filter(|_| !cancelled);
    live_end.finish(state);
    let ending = match state {
        JourneyState::Interrupted if held.is_some() => {
            let (stop, keys, why) = held.unwrap_or_default();
            let stops = if keys.len() == 1 { "stop" } else { "stops" };
            let reason = format!(
                "{stops} {} did not start: {why}. Then go on: {}",
                keys.join(", "),
                resume_command(&schedule.root, journey.journey_id())
            );
            Ending::Stopped { stop, reason }
        }
        JourneyState::Completed => Ending::Completed,
        JourneyState::Cancelled if stopped.is_none() => Ending::Cancelled,
        _ => {
            let command = resume_command(&schedule.root, journey.journey_id());
            let (mut first, mut reasons, mut asks) = (None, Vec::new(), None);
            for (key, i) in &scheduled {
                match sched.status(key) {
                    Some(Status::WaitingApproval) => {
                        let holds = sched.pending(key);
                        let mut why = format!(
                            "stop {key} is waiting for your approval of {}",
                            holds.join(", ")
                        );
                        for (from, _) in holds.iter().filter_map(|h| {
                            h.strip_prefix(driver_handoff::HOLD_PREFIX)?
                                .split_once("->")
                        }) {
                            if let Some(j) = wf.index(from) {
                                let text = summaries.get(from).map_or("", String::as_str);
                                let transfer = DriverTransfer {
                                    context: Context {
                                        journey_id: journey.journey_id().to_string(),
                                        plan_hash: sched.plan_hash().to_owned(),
                                        from: party(j),
                                        to: party(*i),
                                    },
                                    items: vec![driver_handoff::item(
                                        from,
                                        "stop_output",
                                        text.as_bytes(),
                                    )],
                                };
                                let preview = driver_handoff::preview(&transfer);
                                why.push_str(&format!(
                                    ". {}",
                                    preview["text"].as_str().unwrap_or_default()
                                ));
                            }
                        }
                        reasons.push(why);
                    }
                    Some(Status::RequiresReconciliation)
                        if live_of.contains_key(key)
                            && live::journal_path(&dir, journey.attempt_id()).exists() =>
                    {
                        reasons.push(format!(
                            "stop {key} was going when busfactory ended, and going on may do part of it again"
                        ));
                    }
                    Some(Status::RequiresReconciliation) => {
                        asks.get_or_insert(key);
                    }
                    _ => continue,
                }
                first.get_or_insert(i + 1);
            }
            let how = match asks {
                Some(key) => {
                    reasons.push(format!("stop {key} may or may not have happened"));
                    format!(
                        "Check, then: {command} --applied {key} or: {command} --not-applied {key}"
                    )
                }
                None if reasons.len() == 1 => format!("To approve it: {command}"),
                None => format!("To approve them: {command}"),
            };
            let (stop, reason) = match first {
                Some(stop) => (stop, format!("{}. {how}", reasons.join(". "))),
                None => stopped.unwrap_or_else(|| {
                    let last = sched
                        .events()
                        .iter()
                        .rev()
                        .find(|e| e.kind == EventKind::Escalated);
                    let stop = last
                        .and_then(|e| e.stop.as_deref())
                        .and_then(|k| wf.index(k))
                        .map_or(1, |i| i + 1);
                    let why = last.map_or("the journey did not finish", |e| &e.reason_code);
                    (stop, why.to_owned())
                }),
            };
            Ending::Stopped { stop, reason }
        }
    };
    let waits = matches!(
        state,
        JourneyState::Interrupted
            | JourneyState::WaitingApproval
            | JourneyState::RequiresReconciliation
    );
    let held = match &ending {
        Ending::Stopped { reason, .. } if waits => Some(reason.clone()),
        _ => None,
    };
    Ok(Scheduled {
        journey_id: journey.journey_id(),
        state,
        held,
        report: Report { attempts, ending },
    })
}
