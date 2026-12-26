//! The startup sequence (02 section 7) as ten ordered steps, and shutdown as the same steps
//! stopped in reverse. A step that fails stops the ones already started before the error goes up,
//! so a half-started session never leaves a runtime or a registered secret behind.
//!
//! Step 1 is where the command line, already parsed by clap in `main`, gets its prompt and its
//! cross-flag checks. What the later tasks fill in is named at the step that will host it: the
//! SQLite index (B2.4) at 3, hydrating a snapshot (B2.4) at 4, the hook runner and file watcher
//! (B1.3) at 7 and 9, the TUI at 8.

use std::collections::BTreeSet;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busfactory_core::assist::Seat;
use busfactory_core::config::{self, Loaded};
use busfactory_core::continuity::{transfer, Layout};
use busfactory_core::driver::discover::{discover, scope_dirs, Discovered};
use busfactory_core::permission::bypass_allowed;
use busfactory_core::persist::fs::create_private_dir;
use busfactory_core::persist::index::Index;
use busfactory_core::persist::paths::{project_dir, Paths};
use busfactory_core::persist::retention::prune_if_due;
use busfactory_core::persist::session::{check_current, read_runs, SessionMeta, SessionWriter};
use busfactory_core::route::host::{Grants, RouteSchedule};
use busfactory_core::{
    expand, parse_mentions, AccountName, AccountRegistry, AccountView, App, AssignDriver,
    AutoTransfer, Bash, Budgets, BusfactoryError, Compactor, CreateTransfer, CredentialStore,
    DriverName, Effects, Fork, Gate, HookEvent, HookInput, HookRunner, Limits, LogbookUpdate,
    MemoryAppend, MemoryRead, MemoryWrite, ModelCompactor, ModelDefaults, ModelId, Msg,
    Orchestrator, PermissionMode, Recall, Redactor, ResumeShift, Roster, RunCost, RunRoute,
    Sandbox, SelectHints, SendMessage, SessionId, ShiftConfig, ShiftDeps, ShiftHandle, ShiftResult,
    Start, ToolExecutor, ToolLimits, ToolPattern, ToolRegistry, Triggers, WebFetch, MSG_CAPACITY,
};
use busfactory_graph::mini::MiniGraph;
use busfactory_provider::fake::{FakeProvider, Script};
use busfactory_provider::{
    AuthMethodKind, ConfigError, ModelRef, Provider, ProviderConfig, ProviderFactory, ProviderId,
    ProviderRegistry,
};
use notify::RecursiveMode;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::cli::{Global, RunArgs};
use crate::continuity::{self, Continuity};
use crate::control::{self, Line};
use crate::driver_watch::{self, DriverWatch};
use crate::events;
use crate::keychain::OsKeychain;
use crate::launch::ChildLauncher;
use crate::net::Net;
use crate::providers::{builtin_factories, provider_configs, refresh_stale_models};
use crate::signals::Signals;
use crate::trace::TraceGuard;

pub struct Session {
    pub id: SessionId,
    pub dir: PathBuf,
    meta: SessionMeta,
}

/// What step 6 settles: the accounts a session can pick from, and where their keys come from.
pub struct Accounts {
    pub registry: Arc<AccountRegistry>,
    pub store: Arc<CredentialStore>,
    pub script_text: String,
    /// No account is configured, so the built-in fake stands in with its fixed key.
    pub builtin: bool,
}

/// Everything the steps hand to each other. A field is `None` until its step has run.
pub struct Ctx {
    pub global: Global,
    pub run: RunArgs,
    /// The TUI (`busfactory` on a terminal): an empty prompt is fine and stdin is the keyboard.
    pub interactive: bool,
    pub redactor: Redactor,
    pub prompt: String,
    pub cwd: PathBuf,
    pub paths: Option<Paths>,
    pub loaded: Option<Loaded>,
    pub start: Option<crate::start::Start>,
    pub session: Option<Session>,
    pub app: Option<App<MiniGraph>>,
    pub drivers: Option<Discovered>,
    pub accounts: Option<Accounts>,
    pub rt: Option<Runtime>,
    pub signals: Option<Signals>,
    pub driver_watch: Option<DriverWatch>,
    pub transfer_watch: Option<DriverWatch>,
    /// Everything the session writes to its directory; `None` until the graph exists.
    pub writer: Option<SessionWriter>,
    pub plan: Option<(ShiftConfig, ShiftDeps)>,
    /// Starts the lead's children, hands their results back and holds the limits.
    pub orch: Option<Arc<Orchestrator>>,
    pub launcher: Option<Arc<ChildLauncher>>,
    /// The connection to this program's own `busfactory mcp`, which the route author uses; `None`
    /// when the user has their own `[mcp.busfactory]` or it did not start.
    pub author: Option<Arc<busfactory_core::mcp::Client>>,
    /// What runs `[hooks]` and the definitions' hooks; runs nothing under `--no-hooks`.
    pub hooks: Option<Arc<HookRunner>>,
    pub rx: Option<mpsc::Receiver<Msg>>,
    pub handle: Option<ShiftHandle>,
    pub finished: Option<ShiftResult>,
    pub interrupted: bool,
    /// The control channel on stdin (`--json` with the prompt on the command line).
    pub control: Option<mpsc::UnboundedReceiver<Line>>,
    /// The other end of what the `route` tool sends the attached session (#353); only an
    /// interactive session started with `--control-attach` has one.
    pub attached_stops: Option<mpsc::Receiver<busfactory_core::attach::Dispatch>>,
    /// The pool of attached sessions, shared by the registry and the route tool (#479).
    pub attach_pool: Option<Arc<busfactory_core::attach_pool::Shared>>,
    /// The `route` tool, which `/route run` reaches directly when no lead runs (#530).
    pub route_tool: Option<Arc<RunRoute>>,
    /// The Journeys of live CLIs this process owns (#800); `None` where there is no pty host.
    pub journeys: Option<Arc<busfactory_core::live::Journeys>>,
    pub max_cost_usd: Option<f64>,
    pub run_cost: Option<Arc<RunCost>>,
    #[cfg(unix)]
    pub otlp: Option<Arc<crate::live_host::Otlp>>,
    /// The outcome for the transfer from `--outcome` or `BUSFACTORY_OUTCOME`, canonical.
    pub outcome: Option<String>,
    /// The logbook, transfers, memory and learnings of the session (01 section 8).
    pub continuity: Option<Continuity>,
    /// Closes the `--trace` file when the session's context is dropped.
    pub trace_guard: Option<TraceGuard>,
    /// `start <name>` and `stop <name>`, in the order they happened.
    pub trace: Vec<String>,
}

impl Ctx {
    pub fn new(global: Global, run: RunArgs, redactor: Redactor) -> Self {
        Self {
            global,
            run,
            interactive: false,
            redactor,
            prompt: String::new(),
            cwd: PathBuf::new(),
            paths: None,
            loaded: None,
            start: None,
            session: None,
            app: None,
            drivers: None,
            accounts: None,
            rt: None,
            signals: None,
            driver_watch: None,
            transfer_watch: None,
            writer: None,
            plan: None,
            orch: None,
            launcher: None,
            author: None,
            hooks: None,
            rx: None,
            handle: None,
            finished: None,
            interrupted: false,
            control: None,
            attached_stops: None,
            attach_pool: None,
            route_tool: None,
            journeys: None,
            max_cost_usd: None,
            run_cost: None,
            #[cfg(unix)]
            otlp: None,
            outcome: None,
            continuity: None,
            trace_guard: None,
            trace: Vec::new(),
        }
    }
}

pub trait Step {
    fn name(&self) -> &'static str;
    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError>;
    fn stop(&mut self, _ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        Ok(())
    }
}

/// A step ran before one it depends on. A bug in the list below, not a user error.
pub fn not_ready(what: &str) -> BusfactoryError {
    std::io::Error::other(format!("startup order: {what} is not ready")).into()
}

/// The ten steps of 02 section 7, in order.
pub fn steps() -> Vec<Box<dyn Step>> {
    vec![
        Box::new(ParseCli),
        Box::new(LoadConfig),
        Box::new(OpenSession),
        Box::new(BuildGraph),
        Box::new(DiscoverDrivers),
        Box::new(LoadAccounts),
        Box::new(StartRuntime),
        Box::new(EnterLoop),
        Box::new(StartHooks::default()),
        Box::new(SubmitPrompt),
    ]
}

/// What the TUI needs before it can draw: steps 1 to 8. Step 8 wires the orchestrator and the
/// launcher into the app's effects and builds no lead: the reducer queues the lead when the first
/// prompt is sent, and the launcher starts it like any other run.
pub fn interactive_stops() -> Vec<Box<dyn Step>> {
    vec![
        Box::new(ParseCli),
        Box::new(LoadConfig),
        Box::new(OpenSession),
        Box::new(BuildGraph),
        Box::new(DiscoverDrivers),
        Box::new(LoadAccounts),
        Box::new(StartRuntime),
        Box::new(EnterLoop),
    ]
}

/// Starts the steps in order. On a failure the steps already started are stopped in reverse and
/// the error is returned; on success the started steps come back for `stop`.
pub fn start(
    steps: Vec<Box<dyn Step>>,
    ctx: &mut Ctx,
) -> Result<Vec<Box<dyn Step>>, BusfactoryError> {
    let mut started: Vec<Box<dyn Step>> = Vec::new();
    for mut step in steps {
        ctx.trace.push(format!("start {}", step.name()));
        match step.start(ctx) {
            Ok(()) => started.push(step),
            Err(e) => {
                // The failed step may have got part of the way, so it is stopped as well.
                started.push(step);
                let _ = stop(started, ctx);
                return Err(e);
            }
        }
    }
    Ok(started)
}

/// Stops in reverse. Every step gets its turn even if an earlier one failed; the first error is
/// the one returned.
pub fn stop(mut started: Vec<Box<dyn Step>>, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
    let mut first = None;
    while let Some(mut step) = started.pop() {
        ctx.trace.push(format!("stop {}", step.name()));
        if let Err(e) = step.stop(ctx) {
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

// 1 ---------------------------------------------------------------------------------------

struct ParseCli;

impl Step for ParseCli {
    fn name(&self) -> &'static str {
        "parse-cli"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let usage = |m: &str| BusfactoryError::Usage(m.to_owned());
        if ctx.global.permission_mode.as_deref() == Some("bypass")
            && std::env::var("BUSFACTORY_I_KNOW").as_deref() != Ok("1")
        {
            return Err(usage(
                "bypass also needs BUSFACTORY_I_KNOW=1 in the environment",
            ));
        }
        ctx.outcome = crate::env::outcome(ctx.run.outcome.as_deref(), |v| std::env::var(v).ok())?;
        ctx.cwd = ctx.global.project_dir()?;
        if ctx.interactive {
            // The prompt, if one was given, waits in the input line for the user to send.
            ctx.prompt = ctx.run.prompt.clone().unwrap_or_default();
            return Ok(());
        }
        // With `--json` and the prompt on the command line, what follows on stdin is the control
        // channel (06 section 2). A prompt read from stdin uses all of it.
        let stdin_is_input = matches!(ctx.run.prompt.as_deref(), None | Some("-"));
        if ctx.global.json && !stdin_is_input && !std::io::stdin().is_terminal() {
            let (tx, rx) = mpsc::unbounded_channel();
            control::spawn(std::io::BufReader::new(std::io::stdin()), tx);
            ctx.control = Some(rx);
        }
        ctx.prompt = match ctx.run.prompt.as_deref() {
            Some(p) if p != "-" => p.to_owned(),
            None if std::io::stdin().is_terminal() => String::new(),
            _ => {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                text.trim_end_matches(['\n', '\r']).to_owned()
            }
        };
        // `--driver` may bring its own `initial_prompt`, which the loop step looks up.
        if ctx.prompt.trim().is_empty() && ctx.global.driver.is_none() {
            return Err(usage(
                "busfactory run [OPTIONS] <PROMPT>  (or pipe the prompt on stdin)",
            ));
        }
        Ok(())
    }
}

// 2 ---------------------------------------------------------------------------------------

pub(crate) fn warn_once(warnings: &[String]) {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    for warning in warnings {
        if said.insert(warning.clone()) {
            eprintln!("busfactory: warning: {warning}");
        }
    }
}

struct LoadConfig;

impl Step for LoadConfig {
    fn name(&self) -> &'static str {
        "config"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let paths = ctx.global.paths()?;
        let project = project_dir(&ctx.cwd).join("settings.toml");
        let mut loaded = match &ctx.start {
            Some(start) => start.loaded.clone(),
            None => config::load(&paths.config_file(), Some(&project))?,
        };
        warn_once(&loaded.warnings);
        ctx.max_cost_usd = crate::env::apply_limits(&mut loaded.config, |v| std::env::var(v).ok())?;
        ctx.run_cost = (!ctx.interactive).then(|| Arc::new(RunCost::new(ctx.max_cost_usd)));
        // `[control]` switches on what the `--control-*` flags do (#516); a flag stays on over `false`.
        let control = &loaded.config.control;
        ctx.global.control_present |= control.present;
        ctx.global.control_attach |= control.attach;
        ctx.global.control_permission |= control.permission;
        #[cfg(not(unix))]
        if ctx.global.control_attach
            || ctx.global.control_present
            || ctx.global.control_permission
            || !control.mcp_allow.is_empty()
        {
            eprintln!("busfactory: warning: the control switches (--control-* and [control]) need the control socket, which this platform does not have, so they do nothing");
        }

        // The log file is private, rotated, and everything written to it passes the redactor.
        // Never the terminal.
        ctx.trace_guard = crate::logging::init(
            &ctx.global,
            &paths,
            loaded.config.persist.log_files_kept,
            &ctx.redactor,
            std::env::var("BUSFACTORY_LOG").ok().as_deref(),
        );
        ctx.paths = Some(paths);
        ctx.loaded = Some(loaded);
        Ok(())
    }
}

// 3 ---------------------------------------------------------------------------------------

struct OpenSession;

impl Step for OpenSession {
    fn name(&self) -> &'static str {
        "session"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let paths = ctx.paths.as_ref().ok_or_else(|| not_ready("paths"))?;
        let cfg = &ctx
            .loaded
            .as_ref()
            .ok_or_else(|| not_ready("config"))?
            .config;
        // Sessions past their retention go first, at most once a day (07 section 4).
        let days = u64::from(cfg.persist.session_retention_days);
        if let Err(e) = prune_if_due(paths, SystemTime::now(), Duration::from_secs(days * 86_400)) {
            eprintln!("busfactory: warning: pruning old sessions: {e}");
        }
        let id = SessionId::new();
        let dir = ctx
            .run
            .session_dir
            .clone()
            .unwrap_or_else(|| paths.state.join("sessions").join(id.to_string()));
        check_current(&dir)?;
        create_private_dir(&dir.join("runs"))?;
        // Resuming a shift goes on in its own session: same id and start, the same meta file.
        let old = ctx
            .run
            .resume
            .and(ctx.run.session_dir.as_ref())
            .and_then(|d| SessionMeta::read(d).ok());
        let meta = match old {
            Some(old) => old,
            None => SessionMeta::new(
                id,
                events::rfc3339(SystemTime::now()),
                ctx.global.topic.clone(),
                ctx.cwd.clone(),
                ctx.global.driver.as_deref().unwrap_or("lead"),
            ),
        };
        let id = meta.id.parse().unwrap_or(id);
        meta.write(&dir)?;
        ctx.session = Some(Session { id, dir, meta });
        Ok(())
    }

    /// The last snapshot, the outcome in `session.json`, and the index row. The index is a
    /// cache, so a failure there is a warning.
    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let (Some(session), Some(paths)) = (ctx.session.as_mut(), ctx.paths.as_ref()) else {
            return Ok(());
        };
        if let (Some(w), Some(app)) = (ctx.writer.as_mut(), ctx.app.as_mut()) {
            w.finish(app)?;
        }
        session.meta.outcome = Some(match (&ctx.finished, ctx.interrupted) {
            (Some(r), _) => r.status.as_value(),
            (None, true) => "interrupted".to_owned(),
            (None, false) => "unknown".to_owned(),
        });
        session.meta.transfer_outcome = ctx.outcome.clone();
        session.meta.ended = Some(events::rfc3339(SystemTime::now()));
        session.meta.write(&session.dir)?;
        let indexed = Index::open(&paths.data.join("index.sqlite"))
            .and_then(|mut i| i.upsert(&session.meta, &read_runs(&session.dir)));
        if let Err(e) = indexed {
            eprintln!("busfactory: warning: {e}");
        }
        Ok(())
    }
}

// 4 ---------------------------------------------------------------------------------------

struct BuildGraph;

impl Step for BuildGraph {
    fn name(&self) -> &'static str {
        "graph"
    }

    /// `App::new` registers every static node. The effects sink stays idle on purpose: the run
    /// task executes its own tool calls and also sends `ToolCallRequested`, which the reducer
    /// turns into an approved `Effect::Tool`; a sink that executed it would run every tool twice.
    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let session = ctx.session.as_ref().ok_or_else(|| not_ready("session"))?;
        let cfg = &ctx
            .loaded
            .as_ref()
            .ok_or_else(|| not_ready("config"))?
            .config;
        let mut app = App::new(MiniGraph::new(), now_ms);
        app.record_commits();
        ctx.writer = Some(SessionWriter::open(
            &session.dir,
            ctx.redactor.clone(),
            &cfg.persist,
            cfg.limits.transcript_result_max_bytes,
        )?);
        ctx.app = Some(app);
        Ok(())
    }
}

// 5 ---------------------------------------------------------------------------------------

struct DiscoverDrivers;

impl Step for DiscoverDrivers {
    fn name(&self) -> &'static str {
        "drivers"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let paths = ctx.paths.as_ref().ok_or_else(|| not_ready("paths"))?;
        let cfg = &ctx
            .loaded
            .as_ref()
            .ok_or_else(|| not_ready("config"))?
            .config;
        let dirs = |v: &[String]| -> Vec<PathBuf> { v.iter().map(|d| ctx.cwd.join(d)).collect() };
        let found = match &ctx.start {
            Some(start) => start.drivers.clone(),
            None => discover(
                ctx.global.drivers.as_deref(),
                &ctx.cwd,
                Some(&paths.config.join("drivers")),
                &dirs(&cfg.drivers.extra_dirs),
                &dirs(&cfg.drivers.trusted_dirs),
            )
            .map_err(|e| BusfactoryError::Usage(e.to_string()))?,
        };
        warn_once(&found.warnings);
        let app = ctx.app.as_mut().ok_or_else(|| not_ready("graph"))?;
        app.step(Msg::DriversReloaded {
            defs: found.drivers.values().cloned().collect(),
            warnings: found.warnings.clone(),
        })?;
        ctx.drivers = Some(found);
        Ok(())
    }
}

// 6 ---------------------------------------------------------------------------------------

struct LoadAccounts;

/// The accounts of the config files as they are now: a registry over freshly built providers, and
/// what the graph may know about each. A login or a logout in the terminal calls this after the
/// config changed, so the new account is selectable without a restart.
pub(crate) fn reload_accounts(
    paths: &Paths,
    project_settings: &Path,
    factories: &[Box<dyn ProviderFactory>],
) -> Result<(Arc<AccountRegistry>, Vec<AccountView>, config::Defaults), BusfactoryError> {
    let cfg = config::load(&paths.config_file(), Some(project_settings))?.config;
    let configs = provider_configs(&cfg.accounts, &cfg.providers, paths)?;
    let providers = Arc::new(ProviderRegistry::new(factories, &configs)?);
    let registry = Arc::new(AccountRegistry::new(&cfg, providers));
    let views = account_views(&cfg, &registry);
    Ok((registry, views, cfg.defaults))
}

#[cfg(test)]
mod model_rows;
#[cfg(test)]
mod reload;

/// What the graph may know about each enabled account, with the models its provider's tables
/// list. Used at startup and by a reload after an account was added or removed.
pub(crate) fn account_views(cfg: &config::Config, registry: &AccountRegistry) -> Vec<AccountView> {
    cfg.accounts
        .iter()
        .filter(|a| a.enabled)
        .map(|a| AccountView {
            name: a.account_name(),
            provider: a.provider.as_str().into(),
            label: a.label.clone().unwrap_or_else(|| a.name.clone()),
            default_model: a.default_model.as_deref().map(|m| ModelId(m.into())),
            key_ref: a.key_ref().map_or_else(|| "none".into(), |k| k.to_string()),
            models: registry.model_views(&a.account_name()),
        })
        .collect()
}

/// Hands out the one scripted fake the session was started with, whatever its config.
struct Scripted(Arc<dyn Provider>);

impl ProviderFactory for Scripted {
    fn id(&self) -> ProviderId {
        ProviderId("fake")
    }

    fn build(&self, _: &ProviderConfig) -> Result<Arc<dyn Provider>, ConfigError> {
        Ok(self.0.clone())
    }

    fn auth_methods(&self) -> &'static [AuthMethodKind] {
        &[AuthMethodKind::ApiKey, AuthMethodKind::None]
    }
}

impl Step for LoadAccounts {
    fn name(&self) -> &'static str {
        "accounts"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let cfg = &ctx
            .loaded
            .as_ref()
            .ok_or_else(|| not_ready("config"))?
            .config;

        let given = match &ctx.start {
            Some(start) => start.script.clone(),
            None => ctx
                .run
                .script
                .as_deref()
                .map(crate::start::read_script)
                .transpose()?,
        };
        let script_text = given.unwrap_or_else(|| include_str!("../assets/explore.ron").to_owned());
        let script = Script::from_ron(&script_text)
            .map_err(|e| BusfactoryError::Usage(format!("script: {e}")))?;
        let mut factories: Vec<Box<dyn ProviderFactory>> =
            vec![Box::new(Scripted(Arc::new(FakeProvider::new(script))))];
        let store = Arc::new(CredentialStore::new(
            Arc::new(OsKeychain),
            ctx.redactor.clone(),
        ));
        factories.extend(
            builtin_factories(store.clone())
                .into_iter()
                .filter(|f| f.id().0 != "fake"),
        );
        let paths = ctx.paths.as_ref().ok_or_else(|| not_ready("paths"))?;
        let configs = provider_configs(&cfg.accounts, &cfg.providers, paths)?;
        let providers = Arc::new(ProviderRegistry::new(&factories, &configs)?);
        let builtin = cfg.accounts.is_empty();
        if !builtin {
            refresh_stale_models(
                &cfg.accounts,
                providers.clone(),
                store.clone(),
                paths.cache.join("models"),
            );
        }

        let mut effective = cfg.clone();
        if builtin {
            effective.accounts.push(config::Account {
                name: "fake".into(),
                provider: "fake".into(),
                auth: config::Auth {
                    none: true,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        let registry = Arc::new(AccountRegistry::new(&effective, providers));
        let views = account_views(&effective, &registry);
        ctx.accounts = Some(Accounts {
            registry,
            store,
            script_text,
            builtin,
        });
        let app = ctx.app.as_mut().ok_or_else(|| not_ready("graph"))?;
        app.step(Msg::AccountsReloaded { accounts: views })
    }

    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        if ctx.accounts.as_ref().is_some_and(|a| a.builtin) {
            ctx.redactor.unregister(&AccountName("fake".into()));
        }
        Ok(())
    }
}

// 7 ---------------------------------------------------------------------------------------

/// The tokio runtime and the signal handlers. The hook runner starts here once it exists (B1.3);
/// the watcher on the driver directories starts with the loop, which owns the channel it feeds.
struct StartRuntime;

impl Step for StartRuntime {
    fn name(&self) -> &'static str {
        "runtime"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        // Registered now, so a signal during steps 8 to 10 is queued rather than killing us.
        ctx.signals = Some(Signals::new()?);
        ctx.rt = Some(rt);
        Ok(())
    }

    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        ctx.signals = None;
        #[cfg(unix)]
        if let (Some(otlp), Some(journeys)) = (ctx.otlp.take(), &ctx.journeys) {
            otlp.finish(journeys);
        }
        if let Some(rt) = ctx.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(1));
        }
        Ok(())
    }
}

// 8 ---------------------------------------------------------------------------------------

/// Headless is the only loop so far (`busfactory run`); the TUI loop, with raw mode and the alternate
/// screen, is entered here when it is wired to a terminal. This step settles the lead run.
struct EnterLoop;

impl Step for EnterLoop {
    fn name(&self) -> &'static str {
        "loop"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let cfg = &ctx
            .loaded
            .as_ref()
            .ok_or_else(|| not_ready("config"))?
            .config;
        let acc = ctx.accounts.as_ref().ok_or_else(|| not_ready("accounts"))?;
        let drivers = ctx.drivers.as_ref().ok_or_else(|| not_ready("drivers"))?;
        let session = ctx.session.as_ref().ok_or_else(|| not_ready("session"))?;
        let paths = ctx.paths.as_ref().ok_or_else(|| not_ready("paths"))?;

        // `session resume --run`: the shift's own definition, model and account, from its transcript.
        let resume = match ctx.run.resume {
            Some(run) => {
                let file = session
                    .dir
                    .join("runs")
                    .join(run.to_string())
                    .join("conversation.jsonl");
                let loaded = busfactory_core::run::transcript::load(&file)
                    .map_err(BusfactoryError::Usage)?;
                Some((run, loaded.meta))
            }
            None => None,
        };
        let name: DriverName = match &resume {
            Some((_, meta)) => meta.driver.clone(),
            None => ctx
                .global
                .driver
                .as_deref()
                .unwrap_or("lead")
                .parse()
                .map_err(|e: busfactory_core::InvalidDriverName| {
                    BusfactoryError::Usage(e.to_string())
                })?,
        };
        let mut def = drivers
            .drivers
            .get(&name)
            .ok_or_else(|| BusfactoryError::UnknownDriver(name.to_string()))?
            .clone();

        // `--driver` submits the definition's `initial_prompt` first (01 section 4.2); a prompt
        // on the command line follows it.
        // The TUI starts no lead here: its prompt waits in the input line.
        let mut prompt = if ctx.interactive {
            String::new()
        } else {
            ctx.prompt.clone()
        };
        if let (false, Some(_), Some(initial), None) = (
            ctx.interactive,
            &ctx.global.driver,
            &def.initial_prompt,
            &resume,
        ) {
            prompt = if prompt.trim().is_empty() {
                initial.clone()
            } else {
                format!("{initial}\n\n{prompt}")
            };
        }
        if prompt.trim().is_empty() && !ctx.interactive {
            return Err(BusfactoryError::Usage(
                "busfactory run [OPTIONS] <PROMPT>  (or pipe the prompt on stdin)".into(),
            ));
        }
        // `@driver-<name> <rest>` opens the lead with an assign to that driver (01 section 4.2).
        // Each `@driver-<name>` in the prompt is one such assign (#390).
        let mut forced = Vec::new();
        for (driver, rest) in parse_mentions(&prompt)
            .into_iter()
            .filter(|_| resume.is_none())
        {
            if !drivers.drivers.contains_key(&driver) {
                return Err(BusfactoryError::UnknownDriver(driver.to_string()));
            }
            if rest.is_empty() {
                return Err(BusfactoryError::Usage(format!(
                    "@driver-{driver}: say what it should do"
                )));
            }
            forced.push((
                "assign_driver".to_owned(),
                serde_json::json!({"driver": driver, "prompt": rest, "background": false}),
            ));
        }
        // `--route <name>` takes the prompt as the route's input (01 section 8.4); the lead
        // opens with a `route` call and then goes on with the report in hand.
        let route_dirs = busfactory_core::route::dirs(&ctx.cwd, Some(&paths.config));
        if let (Some(name), None) = (ctx.run.route.clone(), &resume) {
            // The scheduler runs what the chain runner calls plan-only (#427); what neither can
            // run is refused here, before anything starts.
            let listed = match &ctx.start {
                Some(start) => start.routes.clone(),
                None => busfactory_core::route::list(&route_dirs),
            };
            let found = listed.into_iter().find(|f| f.name == name).ok_or_else(|| {
                BusfactoryError::Usage(format!("no route named {name} (busfactory route list)"))
            })?;
            let wf = found.trusted().map_err(BusfactoryError::Usage)?;
            if let Some(why) = busfactory_core::route::host::unhosted(wf) {
                return Err(BusfactoryError::Usage(why));
            }
            #[cfg(unix)]
            if wf.stops.iter().any(|s| s.live) && !ctx.run.headless {
                let rt = ctx.rt.as_ref().ok_or_else(|| not_ready("runtime"))?;
                rt.block_on(crate::live_host::claude()).map_err(|why| {
                    BusfactoryError::Usage(format!(
                        "route {name} has live stops and {why}; nothing was started. To run them as the headless child instead: busfactory route run --headless {name}"
                    ))
                })?;
            }
            // A headless run has no attached session to hand the stop to, so nothing starts.
            if wf.uses_attached() {
                return Err(BusfactoryError::Usage(format!(
                    "route {name} has an attached stop, which runs from the interactive session started with --control-attach (/route run {name}); nothing was started"
                )));
            }
            forced = vec![(
                "route".to_owned(),
                serde_json::json!({"name": name, "input": prompt}),
            )];
            prompt = format!("/route {name} {prompt}");
        }
        let limits = Limits::resolve(cfg, |k| std::env::var(k).ok())?;

        // `--permission-mode` overrides the definition; `bypass` from either needs the variable.
        if let Some(mode) = ctx.global.permission_mode.as_deref() {
            def.permission_mode = parse_mode(mode)?;
        }
        let i_know = std::env::var("BUSFACTORY_I_KNOW").ok();
        let bypass = bypass_allowed(def.permission_mode, i_know.as_deref())?;
        let pattern = |flag: &str, text: &str| {
            let parsed = text.parse::<ToolPattern>().map_err(|()| {
                BusfactoryError::Usage(format!("{flag} {text}: want tool or tool(specifier)"))
            })?;
            match busfactory_core::driver::validate::tool_is_known(&parsed.tool) {
                true => Ok(parsed),
                false => Err(BusfactoryError::Usage(format!(
                    "{flag} {text}: `{}` is not a tool busfactory has",
                    parsed.tool
                ))),
            }
        };
        for text in &ctx.global.deny {
            def.tools.deny.push(pattern("--deny", text)?);
        }
        let mut pre_approved = Vec::new();
        for text in &cfg.tools.allow {
            pre_approved.push(pattern("tools.allow", text)?);
        }
        for text in &ctx.global.allow {
            pre_approved.push(pattern("--allow", text)?);
        }

        let session_default = acc.registry.model_ref(
            ctx.global
                .model
                .as_deref()
                .or(cfg.defaults.model.as_deref())
                .unwrap_or("fake-small"),
        );
        let pick =
            |cli: &Option<String>, conf: &Option<String>| match cli.as_ref().or(conf.as_ref()) {
                Some(s) if s == "off" => None,
                Some(s) => Some(acc.registry.model_ref(s)),
                None => Some(session_default.clone()),
            };
        let defaults = ModelDefaults {
            default_model: Some(session_default.clone()),
            instructor_model: pick(&ctx.global.instructor, &cfg.defaults.instructor_model),
            navigator_model: pick(&ctx.global.navigator, &cfg.defaults.navigator_model),
            swarm_model: pick(&None, &cfg.defaults.swarm_model),
        };

        let (tx, rx) = mpsc::channel(MSG_CAPACITY);
        let orch = Orchestrator::new(limits.clone(), tx.clone());
        let mut roster = Roster::of(drivers.drivers.values());
        let index_file = paths.data.join("index.sqlite");
        if cfg.drivers.roster_stats && index_file.is_file() {
            // Counts only (H1.5): the suffix never carries a word a past run wrote.
            match Index::open(&index_file) {
                Ok(idx) => {
                    let failed = std::cell::RefCell::new(None);
                    roster.text =
                        busfactory_core::driver::roster::text_with(drivers.drivers.values(), |n| {
                            let s = idx
                                .driver_stats(
                                    n.as_str(),
                                    busfactory_core::driver::roster::RECENT_SHIFTS,
                                )
                                .inspect_err(|e| {
                                    failed.borrow_mut().get_or_insert_with(|| e.to_string());
                                })
                                .ok()?;
                            Some((s.shifts, s.completed))
                        });
                    if let Some(e) = failed.into_inner() {
                        eprintln!("busfactory: warning: roster stats: {e}");
                    }
                }
                Err(e) => eprintln!("busfactory: warning: roster stats: {e}"),
            }
        }
        orch.set_roster(roster);
        let tool_limits = ToolLimits {
            result_max_bytes: cfg.limits.result_max_bytes,
            bash_max_output_bytes: cfg.tools.bash_max_output_bytes,
        };
        // Only the `--json` control channel can answer a prompt in `busfactory run`. Without it
        // `default` mode refuses what would ask, with `PermissionNeeded` then
        // `PermissionDecided { denied, "no tty" }`.
        let bash = Arc::new(
            Bash::new(
                cfg.tools.bash_timeout_secs,
                cfg.hooks.pass_env.clone(),
                std::env::vars().collect(),
                ctx.cwd.clone(),
                session.id.to_string(),
            )
            .with_sandbox(Sandbox {
                kind: cfg.tools.sandbox,
                network: cfg.tools.sandbox_network,
            })
            // This same binary is the depot client. If it cannot name itself, `busfactory` on
            // `PATH` is it.
            .with_depot(
                std::env::current_exe().unwrap_or_else(|_| "busfactory".into()),
                &cfg.tools,
            ),
        );
        let gate = Gate {
            allow: pre_approved,
            deny_patterns: cfg.tools.deny_patterns.clone(),
            // A terminal session answers prompts itself, in the permission modal.
            tty: ctx.control.is_some() || ctx.interactive,
            redactor: Some(ctx.redactor.clone()),
            home: std::env::var_os("HOME").map(PathBuf::from),
            live: busfactory_core::live_tools::LiveTools::session().clone(),
        };
        if let Err(e) = busfactory_core::live_tools::LiveTools::session()
            .bind(&paths.config.join("live-tools.toml"))
        {
            eprintln!("busfactory: warning: saved tools not loaded: {e}");
        }
        // `--no-hooks` leaves the runner's default in place, which runs nothing; the trigger
        // hints run nothing either, so they stay.
        let (triggers, trigger_warnings) =
            Triggers::load(&Triggers::files(&ctx.cwd, Some(&paths.config)));
        for w in trigger_warnings {
            eprintln!("busfactory: warning: {w}");
        }
        let hooks = Arc::new(
            if ctx.global.no_hooks {
                HookRunner::default()
            } else {
                HookRunner::new(
                    &cfg.hooks,
                    std::env::vars().collect(),
                    ctx.cwd.clone(),
                    session.id.to_string(),
                    Some(paths.state.join("logs/hooks").join(session.id.to_string())),
                    Some(ctx.redactor.clone()),
                )
            }
            .with_triggers(triggers),
        );
        // `web_fetch` pages and `http` hooks are the sockets core does not own (09 section 8).
        let net = Net::new();
        hooks.set_transport(net.clone());
        let mut registry = ToolRegistry::standard(bash);
        if cfg.tools.web {
            registry.register(Arc::new(WebFetch::new(net.clone())));
        }
        if !cfg.mcp.is_empty() {
            let rt = ctx.rt.as_ref().ok_or_else(|| not_ready("runtime"))?;
            let env: Vec<(String, String)> = std::env::vars().collect();
            let (found, warnings) = rt.block_on(busfactory_core::mcp::connect_all(
                &cfg.mcp,
                &env,
                &ctx.cwd,
                &session.id.to_string(),
            ));
            for w in warnings {
                eprintln!("busfactory: warning: {w}");
            }
            for tool in found {
                registry.register(tool);
            }
        }
        // The route author talks to `busfactory mcp` over stdio, read-only (no `--allow`): started
        // here, at the first point the registry is built, because it is built once. A user's own
        // `[mcp.busfactory]` is theirs and is left alone.
        let wants_author = ctx.interactive || ctx.global.driver.as_deref() == Some("route-author");
        let author = if wants_author && !cfg.mcp.contains_key("busfactory") {
            let rt = ctx.rt.as_ref().ok_or_else(|| not_ready("runtime"))?;
            let server = crate::author::server(false);
            let env: Vec<(String, String)> = std::env::vars().collect();
            let connected = match server {
                Ok(server) => rt.block_on(busfactory_core::mcp::Client::connect(
                    "busfactory",
                    &server,
                    &env,
                    &ctx.cwd,
                    &session.id.to_string(),
                )),
                Err(e) => Err(e),
            };
            match connected {
                Ok((client, listed)) => {
                    for tool in busfactory_core::mcp::tools_of("busfactory", &client, listed) {
                        registry.register(tool);
                    }
                    Some(client)
                }
                Err(why) => {
                    eprintln!("busfactory: warning: mcp.busfactory (the route author): {why}");
                    None
                }
            }
        } else {
            None
        };
        let mut to_attached = None;
        if ctx.interactive && ctx.global.control_attach {
            let (to, from) = mpsc::channel(8);
            ctx.attached_stops = Some(from);
            to_attached = Some(to);
            // The pool's cap is the run cap: attached stops count like any other shift.
            ctx.attach_pool = Some(Arc::new(busfactory_core::attach_pool::Shared::new(
                limits.max_concurrent_shifts as usize,
            )));
        }
        #[cfg(unix)]
        {
            let rt = ctx.rt.as_ref().ok_or_else(|| not_ready("runtime"))?;
            let _in = rt.enter();
            let caps = busfactory_core::live::Caps {
                journeys: cfg.limits.max_live_journeys as usize,
                shifts: limits.max_concurrent_shifts as usize,
                clis_per_account: cfg.limits.max_clis_per_account as usize,
            };
            match crate::live_host::start(&paths.state, caps, &ctx.redactor, ctx.run_cost.clone()) {
                Ok((journeys, otlp)) => {
                    let _ = orch.live.set(journeys.clone());
                    ctx.journeys = Some(journeys);
                    ctx.otlp = otlp;
                }
                Err(e) => eprintln!("busfactory: warning: live CLIs cannot run here: {e}"),
            }
        }
        // Routes run on the scheduler (#427). Approvals come only from the command line.
        let scheduled_launcher = Arc::new(std::sync::OnceLock::new());
        let timetable = RouteSchedule {
            root: paths.state.join("route-runs"),
            grants: std::sync::Mutex::new(ctx.run.route.clone().map(|route| Grants {
                route,
                approve: ctx.run.approve.clone(),
                reconcile: ctx.run.reconcile.clone(),
                resume: ctx.run.carry_on,
                max_parallel: ctx.run.max_parallel,
                headless: ctx.run.headless,
                carry_on: false,
            })),
            by: std::env::var("USER")
                .ok()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| "local-user".into()),
            redactor: ctx.redactor.clone(),
            port: Arc::new(crate::route_host::Port {
                launcher: scheduled_launcher.clone(),
                cwd: ctx.cwd.clone(),
                extensions: paths.data.join("extensions"),
                policy: paths.config.join("extension-policy.toml"),
                traces: paths.state.join("traces"),
                redactor: ctx.redactor.clone(),
                journeys: ctx.journeys.clone(),
                max_cost_usd: ctx.max_cost_usd,
                run_cost: ctx.run_cost.clone(),
                notes: !ctx.interactive && !ctx.global.json,
                project_entries: cfg.limits.max_project_entries,
                pinned: ctx
                    .start
                    .as_ref()
                    .and_then(|s| s.saved.as_ref())
                    .map(|s| (s.id, s.plan.clone())),
            }),
        };
        let mut route = RunRoute::new(
            orch.clone(),
            hooks.clone(),
            route_dirs.clone(),
            to_attached,
            Some(timetable),
            ctx.attach_pool.clone(),
        );
        if let Some(start) = &ctx.start {
            route = route.with_routes(start.routes.clone());
        }
        let route = Arc::new(route);
        ctx.route_tool = Some(route.clone());
        registry.register(route);
        registry.register(Arc::new(AssignDriver::new(orch.clone())));
        // Skills (EPIC H): the tool only exists when there is something to load.
        let skill_user = paths.config.join("skills");
        let skill_extra: Vec<PathBuf> = cfg
            .skills
            .extra_dirs
            .iter()
            .map(|d| ctx.cwd.join(d))
            .collect();
        let skills = busfactory_core::skill::discover(&ctx.cwd, Some(&skill_user), &skill_extra);
        busfactory_core::skill::set_session_dirs(Some(skill_user), skill_extra);
        if !skills.skills.is_empty() {
            let tool = busfactory_core::tools::SkillTool::new(Arc::new(skills));
            registry.register(Arc::new(tool));
        }
        registry.register(Arc::new(Fork::new(orch.clone())));
        registry.register(Arc::new(ResumeShift::new(orch.clone())));
        registry.register(Arc::new(SendMessage::new(orch.clone())));
        // The logbook, the transfers and the memory (01 section 8). The allow-list decides who
        // gets which: the continuity tools are the lead's, `memory_*` need `memory:`.
        let layout = Layout::new(&ctx.cwd, cfg, &paths.data, ctx.global.topic.as_deref())
            .map_err(BusfactoryError::Usage)?;
        registry.register(Arc::new(LogbookUpdate::new(
            layout.clone(),
            ctx.redactor.clone(),
        )));
        registry.register(Arc::new(CreateTransfer::new(
            layout.clone(),
            ctx.redactor.clone(),
            ctx.outcome.clone(),
        )));
        registry.register(Arc::new(Recall::new(
            layout.clone(),
            cfg.memory.recall_k as usize,
        )));
        registry.register(Arc::new(MemoryRead));
        registry.register(Arc::new(MemoryWrite::new(ctx.redactor.clone())));
        registry.register(Arc::new(MemoryAppend::new(ctx.redactor.clone())));
        let tools = ToolExecutor::with_gate(registry, gate)
            .map_err(|e| BusfactoryError::Usage(format!("tools.deny_patterns: {e}")))?;
        let tools = Arc::new(tools);
        let launcher = Arc::new(ChildLauncher {
            drivers: std::sync::RwLock::new(
                drivers
                    .drivers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            live: std::sync::RwLock::new(crate::launch::Live {
                registry: acc.registry.clone(),
                builtin: acc.builtin,
                defaults: defaults.clone(),
                session_default: session_default.clone(),
            }),
            store: acc.store.clone(),
            redactor: ctx.redactor.clone(),
            tools: tools.clone(),
            hooks: hooks.clone(),
            deny: ctx
                .global
                .deny
                .iter()
                .filter_map(|t| t.parse().ok())
                .collect(),
            cwd: ctx.cwd.clone(),
            runs_dir: session.dir.join("runs"),
            limits: tool_limits,
            budgets: Budgets {
                run: ctx.run_cost.clone(),
                ..Budgets::from(&cfg.limits)
            },
            data_home: Some(paths.data.clone()),
            max_spawn_depth: limits.max_spawn_depth,
            chosen: Default::default(),
            defs: Default::default(),
            worktrees: paths.cache.join("worktrees").join(session.id.to_string()),
            assist: Default::default(),
            route_dirs: route_dirs.clone(),
            author_server: author.is_some(),
            author_write: Default::default(),
        });
        let _ = scheduled_launcher.set(launcher.clone());
        // A `prompt` hook asks the session's own model; the account is only touched when some hook
        // wants it, so a session with none never reads a key for this.
        let prompt_hooks = cfg
            .hooks
            .events
            .values()
            .flatten()
            .any(|h| h.kind == busfactory_core::HookKind::Prompt)
            || drivers.drivers.values().any(|d| {
                d.hooks
                    .values()
                    .flatten()
                    .any(|h| h.kind == busfactory_core::HookKind::Prompt)
            });
        if prompt_hooks {
            match launcher.pick(&session_default, &SelectHints::default()) {
                Ok(p) => {
                    let _ = net.seat.set(Seat {
                        provider: p.provider,
                        creds: p.creds,
                        model: p.model,
                        account: p.account,
                        fallback: None,
                    });
                }
                Err(e) => eprintln!("busfactory: warning: prompt hooks have no model to ask: {e}"),
            }
        }
        // The instructor and the navigator get their own models and accounts, or a note on stderr
        // saying why they are off.
        let assist = launcher.set_assist(
            ctx.global.instructor.as_deref(),
            ctx.global.navigator.as_deref(),
            cfg,
        );

        // What the panels call things: the flag that picked the lead's model, and the side seats.
        let model_flag = ctx
            .global
            .model
            .as_ref()
            .map(|m| format!("--model {m}"))
            .or_else(|| {
                cfg.defaults
                    .model
                    .as_ref()
                    .map(|m| format!("defaults.model {m}"))
            });
        let instructor_seat = assist
            .as_ref()
            .and_then(|a| a.instructor.as_ref())
            .map(|a| a.seat.model.0.to_string());
        let navigator_seat = assist
            .as_ref()
            .and_then(|a| a.navigator.as_ref())
            .map(|r| r.label.clone());

        // The lead: `--account`, then the definition's `account`, then the chain (04 section 4.1).
        // `inherit` has no parent here, so it means the session's model. The TUI has none yet.
        let planned = if ctx.interactive {
            None
        } else {
            let (target, hints) = match &resume {
                Some((_, meta)) => (
                    ModelRef::Full(meta.model.clone()),
                    SelectHints {
                        explicit: Some(meta.account.clone()),
                        ..SelectHints::default()
                    },
                ),
                None => (
                    match expand(&def.model, &defaults) {
                        ModelRef::Inherit => session_default.clone(),
                        r => r,
                    },
                    SelectHints {
                        explicit: ctx.global.account.as_deref().map(|a| AccountName(a.into())),
                        driver: def.account.clone(),
                        ..SelectHints::default()
                    },
                ),
            };
            // A missing key fails here, with exit 4, rather than on the first request.
            let picked = launcher.pick(&target, &hints)?;
            let fallback = launcher.fallback_for(&picked.account, &target, def.fallback.as_deref());
            let run = resume
                .as_ref()
                .map_or_else(busfactory_core::ShiftId::new, |(run, _)| *run);
            launcher.remember(run, &picked.account, &picked.model, &def);
            // A resumed shift that worked in a worktree goes back to the one it kept (09 section 7).
            let (cwd, worktree) = match (&resume, def.isolation) {
                (Some(_), busfactory_core::Isolation::Worktree) => {
                    let info = busfactory_core::worktree::create(
                        &ctx.cwd,
                        &launcher.worktrees.join(run.to_string()),
                    )
                    .map_err(BusfactoryError::Usage)?;
                    (info.cwd.clone(), Some(info))
                }
                _ => (ctx.cwd.clone(), None),
            };
            // `/fix <text>` or `/route <name> <text>` as the prompt is the same as `--route`.
            if forced.is_empty() {
                forced.extend(launcher.slash_route(&prompt).filter(|_| resume.is_none()));
            }
            let shift_cfg = ShiftConfig {
                shift: run,
                def,
                prompt,
                parent: None,
                depth: resume.as_ref().map_or(0, |(_, meta)| meta.depth),
                model: picked.model,
                account: picked.account,
                cwd,
                runs_dir: session.dir.join("runs"),
                limits: tool_limits,
                date: events::date(SystemTime::now()),
                data_home: Some(paths.data.clone()),
                budgets: Budgets {
                    run: ctx.run_cost.clone(),
                    ..Budgets::from(&cfg.limits)
                },
                context: Vec::new(),
                background: false,
                max_spawn_depth: limits.max_spawn_depth,
                forced: forced
                    .into_iter()
                    .map(|(tool, input)| (tool.into(), input))
                    .collect(),
                start: if resume.is_some() {
                    Start::Resume
                } else {
                    Start::New
                },
                worktree,
            };
            // The lead writes an auto-transfer before every compaction (`auto_transfer_on_compact`);
            // the same model is asked for learnings when the session ends.
            let compactor = Arc::new(ModelCompactor {
                provider: picked.provider.clone(),
                creds: picked.creds.clone(),
                model: shift_cfg.model.clone(),
                transfer: cfg
                    .continuity
                    .auto_transfer_on_compact
                    .then(|| AutoTransfer {
                        layout: layout.clone(),
                        redactor: ctx.redactor.clone(),
                    }),
            });
            let extractor = compactor.clone();
            let deps = ShiftDeps {
                provider: picked.provider,
                creds: picked.creds,
                tools,
                tx: tx.clone(),
                hooks: hooks.clone(),
                compactor: Some(compactor as Arc<dyn Compactor>),
                assist,
                fallback,
            };
            Some((shift_cfg, deps, extractor))
        };
        let (plan, extractor) = match planned {
            Some((cfg, deps, e)) => (Some((cfg, deps)), Some(e)),
            None => (None, None),
        };
        let session_continuity = Continuity::new(layout, extractor);
        if let Some(app) = ctx.app.as_mut() {
            app.set_limits(&limits)?;
            app.set_session_view(
                model_flag.as_deref(),
                (instructor_seat.as_deref(), instructor_seat.is_some()),
                (navigator_seat.as_deref(), navigator_seat.is_some()),
            )?;
            app.effects =
                Effects::orchestrated(orch.clone(), launcher.clone(), app.store.clone(), |_| {});
        }
        ctx.orch = Some(orch);
        ctx.launcher = Some(launcher);
        ctx.author = author;
        ctx.hooks = Some(hooks);
        ctx.plan = plan;
        ctx.rx = Some(rx);
        if bypass {
            if let Some(app) = ctx.app.as_mut() {
                app.enable_bypass()?;
            }
        }

        if cfg.drivers.reload_on_change && ctx.start.is_none() {
            let (cli_json, cwd) = (ctx.global.drivers.clone(), ctx.cwd.clone());
            let user_dir = paths.config.join("drivers");
            let dirs = |v: &[String]| -> Vec<PathBuf> { v.iter().map(|d| cwd.join(d)).collect() };
            let (extra, trusted) = (
                dirs(&cfg.drivers.extra_dirs),
                dirs(&cfg.drivers.trusted_dirs),
            );
            let watched: Vec<PathBuf> = scope_dirs(&cwd, Some(&user_dir), &extra)
                .into_iter()
                .map(|(_, d)| d)
                .collect();
            let said = tx.downgrade();
            let known = std::sync::Mutex::new(ctx.drivers.as_ref().map_or_else(Vec::new, |a| {
                a.drivers
                    .values()
                    .cloned()
                    .collect::<Vec<busfactory_core::DriverDef>>()
            }));
            let reload = move || {
                let found =
                    discover(cli_json.as_deref(), &cwd, Some(&user_dir), &extra, &trusted).ok()?;
                let defs: Vec<busfactory_core::DriverDef> =
                    found.drivers.values().cloned().collect();
                // The session says what it reloaded, not only that it did (#477).
                let changed = {
                    let mut known = known
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let changed = busfactory_core::driver::reload_summary(&known, &defs);
                    known.clone_from(&defs);
                    changed
                };
                if let (false, Some(tx)) = (changed.is_empty(), said.upgrade()) {
                    let _ = tx.blocking_send(Msg::Said {
                        text: format!("reloaded drivers: {}", changed.join(", ")),
                    });
                }
                Some(Msg::DriversReloaded {
                    defs,
                    warnings: found.warnings,
                })
            };
            match driver_watch::start(&watched, RecursiveMode::NonRecursive, &tx, reload) {
                Ok(w) => ctx.driver_watch = Some(w),
                Err(e) => eprintln!("busfactory: warning: not watching driver directories: {e}"),
            }
        }

        // At `session_start` the lead is shown the topic's newest transfer and the logbook, and
        // `model:transfer:latest` and `model:logbook` are filled in. A resumed shift has its
        // conversation already.
        if let Some(app) = ctx.app.as_mut() {
            let shown = session_continuity.start(app);
            if let (Some((shift_cfg, _)), None) = (ctx.plan.as_mut(), ctx.run.resume) {
                shift_cfg.context.splice(0..0, shown);
            }
        }
        // A second busfactory in the same project can write a transfer at any time, so the directory
        // is watched too (07 section 5).
        let transfers = session_continuity.layout.transfers();
        let reload = {
            let dir = transfers.clone();
            move || transfer::latest(&dir, None).map(|path| Msg::TransferWritten { path })
        };
        ctx.continuity = Some(session_continuity);
        match driver_watch::start(&[transfers], RecursiveMode::Recursive, &tx, reload) {
            Ok(w) => ctx.transfer_watch = Some(w),
            Err(e) => eprintln!("busfactory: warning: not watching the transfer directory: {e}"),
        }
        Ok(())
    }

    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        ctx.driver_watch = None;
        // Session end: a clean worktree a killed run left behind goes, a dirty one stays and
        // `busfactory doctor` lists it (09 section 7).
        if let Some(l) = &ctx.launcher {
            for kept in busfactory_core::worktree::sweep(&l.worktrees) {
                eprintln!(
                    "busfactory: kept worktree with changes: {}",
                    kept.path.display()
                );
            }
        }
        ctx.transfer_watch = None;
        Ok(())
    }
}

// 9 ---------------------------------------------------------------------------------------

/// `session_start` hooks (what they print goes in front of the lead's task), and `session_end`
/// when the steps stop, followed by the continuity work of the end of a session.
#[derive(Default)]
struct StartHooks {
    /// The lead's name and role, kept for `session_end` once the plan has been taken.
    lead: Option<(String, busfactory_core::Role)>,
}

impl StartHooks {
    /// Fires `event` for the session, tells the user about hooks that failed to run, and
    /// returns what they said.
    fn fire(
        ctx: &mut Ctx,
        lead: &(String, busfactory_core::Role),
        event: HookEvent,
        trigger: &str,
    ) -> busfactory_core::Fired {
        let (Some(rt), Some(hooks)) = (ctx.rt.as_ref(), ctx.hooks.clone()) else {
            return busfactory_core::Fired::default();
        };
        let def_hooks = ctx
            .plan
            .as_ref()
            .map(|(cfg, _)| cfg.def.hooks.clone())
            .unwrap_or_default();
        let input = HookInput {
            event,
            matcher: Some(trigger),
            shift: None,
            driver: &lead.0,
            role: lead.1,
            cwd: &ctx.cwd,
            transcript_path: None,
            permission_mode: ctx
                .plan
                .as_ref()
                .map_or(PermissionMode::Default, |(cfg, _)| cfg.def.permission_mode),
            extra: serde_json::Map::new(),
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let fired = rt.block_on(hooks.fire(&input, &def_hooks, &cancel));
        for ran in &fired.ran {
            if let Some(m) = ran
                .outcome
                .message
                .as_deref()
                .filter(|m| m.starts_with("hook error: "))
            {
                eprintln!("busfactory: warning: {m}");
            }
            if let Some(app) = ctx.app.as_mut() {
                let _ = app.step(Msg::HookFired {
                    shift: None,
                    event,
                    outcome: ran.outcome.clone(),
                });
            }
        }
        fired
    }
}

impl Step for StartHooks {
    fn name(&self) -> &'static str {
        "hooks"
    }

    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        if ctx.global.no_hooks {
            eprintln!("busfactory: warning: --no-hooks: no hooks will run");
            return Ok(());
        }
        let (cfg, _) = ctx.plan.as_ref().ok_or_else(|| not_ready("loop"))?;
        let lead = (cfg.def.name.to_string(), cfg.def.role);
        let fired = Self::fire(ctx, &lead, HookEvent::SessionStart, "startup");
        if let Some((cfg, _)) = ctx.plan.as_mut() {
            cfg.context.extend(fired.context);
        }
        self.lead = Some(lead);
        Ok(())
    }

    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        if let Some(lead) = self.lead.take() {
            let failed = ctx
                .finished
                .as_ref()
                .is_none_or(|r| r.status == busfactory_core::ShiftStatus::Failed);
            Self::fire(
                ctx,
                &lead,
                HookEvent::SessionEnd,
                if failed { "error" } else { "exit" },
            );
        }
        // The transfer, the learnings and the index come after the hooks, so a `session_end`
        // hook can still change the logbook. `--no-hooks` does not skip them.
        continuity::end(ctx);
        Ok(())
    }
}

// 10 --------------------------------------------------------------------------------------

struct SubmitPrompt;

impl Step for SubmitPrompt {
    fn name(&self) -> &'static str {
        "prompt"
    }

    /// The lead shift starts with the prompt already in its config.
    fn start(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        let rt = ctx.rt.as_ref().ok_or_else(|| not_ready("runtime"))?;
        let (cfg, deps) = ctx.plan.take().ok_or_else(|| not_ready("loop"))?;
        let _in_runtime = rt.enter();
        let handle = busfactory_core::spawn(cfg, deps);
        // The lead is the parent of the runs it assigns: they report to its mailbox.
        if let Some(orch) = &ctx.orch {
            orch.adopt(handle.id, handle.mailbox.clone(), handle.cancel.clone());
        }
        ctx.handle = Some(handle);
        Ok(())
    }

    /// Cancels the run, and the runs it started, if they are still going and waits a moment for
    /// the lead to flush.
    fn stop(&mut self, ctx: &mut Ctx) -> Result<(), BusfactoryError> {
        if let Some(orch) = &ctx.orch {
            orch.cancel_all();
        }
        if let (Some(h), Some(rt)) = (ctx.handle.take(), ctx.rt.as_ref()) {
            h.cancel.cancel();
            // `drive` may already have joined it; a finished handle must not be polled again.
            if !h.join.is_finished() {
                let _ = rt
                    .block_on(async { tokio::time::timeout(Duration::from_secs(2), h.join).await });
            }
        }
        Ok(())
    }
}

/// The `--permission-mode` values, in the kebab case the flag documents or the snake case the
/// definitions use.
fn parse_mode(s: &str) -> Result<PermissionMode, BusfactoryError> {
    Ok(match s.replace('-', "_").as_str() {
        "default" => PermissionMode::Default,
        "accept_edits" => PermissionMode::AcceptEdits,
        "dont_ask" => PermissionMode::DontAsk,
        "bypass" => PermissionMode::Bypass,
        "plan" => PermissionMode::Plan,
        _ => {
            return Err(BusfactoryError::Usage(format!(
                "--permission-mode {s}: want default, accept-edits, dont-ask, bypass or plan"
            )))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn ctx() -> Ctx {
        Ctx::new(
            Global::default(),
            RunArgs {
                prompt: Some("hi".into()),
                route: None,
                outcome: None,
                script: None,
                record: None,
                session_dir: None,
                resume: None,
                approve: Vec::new(),
                reconcile: Vec::new(),
                carry_on: None,
                ask_approval: false,
                max_parallel: None,
                headless: false,
            },
            Redactor::new(),
        )
    }

    struct Probe {
        name: &'static str,
        fail: bool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Step for Probe {
        fn name(&self) -> &'static str {
            self.name
        }
        fn start(&mut self, _: &mut Ctx) -> Result<(), BusfactoryError> {
            self.log.lock().unwrap().push(format!("up {}", self.name));
            if self.fail {
                Err(BusfactoryError::Usage("boom".into()))
            } else {
                Ok(())
            }
        }
        fn stop(&mut self, _: &mut Ctx) -> Result<(), BusfactoryError> {
            self.log.lock().unwrap().push(format!("down {}", self.name));
            Ok(())
        }
    }

    fn probes(fail_at: Option<usize>, log: &Arc<Mutex<Vec<String>>>) -> Vec<Box<dyn Step>> {
        ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(i, name)| {
                Box::new(Probe {
                    name,
                    fail: fail_at == Some(i),
                    log: log.clone(),
                }) as Box<dyn Step>
            })
            .collect()
    }

    #[test]
    fn the_real_steps_are_the_ten_of_the_spec_in_order() {
        let names: Vec<_> = steps().iter().map(|s| s.name()).collect();
        assert_eq!(
            names,
            [
                "parse-cli",
                "config",
                "session",
                "graph",
                "drivers",
                "accounts",
                "runtime",
                "loop",
                "hooks",
                "prompt"
            ]
        );
    }

    #[test]
    fn steps_start_in_order_and_stop_in_reverse() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut c = ctx();
        let started = start(probes(None, &log), &mut c).unwrap();
        stop(started, &mut c).unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            ["up a", "up b", "up c", "up d", "down d", "down c", "down b", "down a"]
        );
        assert_eq!(c.trace.len(), 8);
        assert_eq!(c.trace[0], "start a");
        assert_eq!(c.trace[7], "stop a");
    }

    #[test]
    fn a_failing_step_unwinds_the_ones_before_it_in_reverse() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut c = ctx();
        let err = start(probes(Some(2), &log), &mut c).err().unwrap();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            *log.lock().unwrap(),
            ["up a", "up b", "up c", "down c", "down b", "down a"]
        );
    }
}
