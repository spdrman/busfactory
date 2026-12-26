//! `busfactory` on a terminal with no subcommand (06 section 5, Q19): the dashboard with an empty
//! prompt. The startup steps run as far as the runtime; what the terminal loop needs from the
//! config, the flags and the environment is settled here, in one function a test can call.

use std::path::{Path, PathBuf};

use busfactory_core::config::Config;
use busfactory_core::persist::paths::Paths;
use std::collections::HashMap;
use std::sync::Arc;

use busfactory_core::{BusfactoryError, Msg, PermissionId, Redactor, Roster, ShiftId, ShiftMail};
use busfactory_tui::app::Options;
use busfactory_tui::input::AccountOp;
use busfactory_tui::keys::Keymap;
use busfactory_tui::{Prompt, Theme};

use crate::cli::{Global, RunArgs};
use crate::launch::ChildLauncher;
use crate::startup::{self, not_ready, Ctx};

/// The environment the loop reads: names, so a test can pass its own.
#[derive(Default)]
pub struct Env {
    pub no_color: Option<String>,
    pub colorterm: Option<String>,
    pub term: Option<String>,
    pub home: Option<String>,
    pub cwd: PathBuf,
    /// The command line, program name first.
    pub args: Vec<String>,
}

impl Env {
    pub fn from_process(cwd: &Path) -> Self {
        let var = |k: &str| std::env::var(k).ok();
        Self {
            no_color: var("NO_COLOR"),
            colorterm: var("COLORTERM"),
            term: var("TERM"),
            home: var("HOME"),
            cwd: cwd.to_owned(),
            args: std::env::args().collect(),
        }
    }
}

/// `/home/me/app` as `~/app`.
fn tilde(cwd: &Path, home: Option<&str>) -> String {
    let shown = cwd.to_string_lossy();
    match home
        .filter(|h| !h.is_empty())
        .and_then(|h| shown.strip_prefix(h))
    {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => shown.into_owned(),
    }
}

/// Everything the terminal loop is told: the theme (flag over config; `NO_COLOR` and `COLORTERM`
/// settle the colours), the mouse (`[ui] mouse` and `--no-mouse`), the key map (`[keys]` with
/// `keys.toml` on top) and where dragged sizes are kept. The strings are warnings to print.
pub fn options(
    global: &Global,
    cfg: &Config,
    paths: &Paths,
    keys_toml: Option<&str>,
    prompt: &str,
    env: &Env,
) -> (Options, Vec<String>) {
    let name = global.theme.as_deref().unwrap_or(&cfg.ui.theme);
    let ascii = global.ascii || cfg.ui.ascii;
    let theme = Theme::resolve(
        name,
        env.no_color.as_deref(),
        env.colorterm.as_deref(),
        ascii,
    );
    let (keys, warnings) = Keymap::load(&cfg.keys, keys_toml);
    let launch: Vec<&str> = env.args.iter().skip(1).map(String::as_str).collect();
    let opts = Options {
        hz: cfg.ui.tick_hz,
        theme,
        keys,
        prompt: {
            let mut p = Prompt::default().with_text(prompt);
            p.cwd = tilde(&env.cwd, env.home.as_deref());
            p.placeholder = std::iter::once("busfactory")
                .chain(launch)
                .collect::<Vec<_>>()
                .join(" ");
            p.hints =
                cfg.ui.hints && sessions_seen(&paths.state) < busfactory_tui::prompt::HINT_SESSIONS;
            p
        },
        mouse: cfg.ui.mouse && !global.no_mouse,
        term: env.term.clone(),
        layout_file: Some(paths.state.join("ui.toml")),
        log_rows: cfg.ui.log_rows,
        msgs: None,
        watch: None,
        mem: None,
        user: None,
        writer: None,
        runs_dir: None,
        drivers_dir: Some(paths.config.join("drivers")),
        validate: None,
        account: None,
        oauth_providers: busfactory_provider::presets::presets()
            .iter()
            .filter(|p| crate::oauth::definition(&p.id, None).is_some())
            .map(|p| p.id.clone())
            .collect(),
        routes: None,
        recorded: None,
        sessions: None,
        depot: None,
        remote: None,
        remote_permission: false,
        remote_attach: (false, false),
        config_file: Some(paths.config_file()),
        control: cfg.control.clone(),
        stops: None,
        remote_kick: None,
        attach_pool: None,
        live: None,
        ending: None,
        leadless: None,
        journals: Some(paths.state.join("route-runs")),
        project: Some(env.cwd.clone()),
    };
    (opts, warnings)
}

/// How many sessions have started before this one: `state/sessions_seen`, one number. The hint
/// row under the prompt is for the first five (`[ui] hints`).
fn sessions_seen(state: &Path) -> u32 {
    std::fs::read_to_string(state.join("sessions_seen"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

fn count_session(state: &Path) {
    let n = sessions_seen(state).saturating_add(1);
    // A hint that fails to count is not worth a message.
    let _ = busfactory_core::persist::fs::create_private_dir(state).and_then(|()| {
        busfactory_core::persist::fs::write_private(state.join("sessions_seen"), n.to_string())
    });
}

/// One account operation from the Accounts screen, run by the same code as `busfactory account`. It
/// returns at once: a provider verify takes seconds, and the dashboard keeps drawing meanwhile.
/// The work runs on a thread of its own (`account test` starts a runtime of its own), and what
/// it did comes back as `Msg::AccountOpDone`, after a `Msg::AccountsReloaded` when the accounts
/// changed. The key stays a `Secret` until the thread feeds it to `account add` as its stdin.
fn account_op(
    op: AccountOp,
    tx: tokio::sync::mpsc::Sender<Msg>,
    paths: &Paths,
    project_settings: &Path,
    redactor: &Redactor,
    launcher: Option<Arc<ChildLauncher>>,
    login: &mut Option<tokio_util::sync::CancellationToken>,
) -> String {
    use crate::account::{self, Io};
    use crate::cli::{AccountAdd, AccountCmd};
    let mut cancel = None;
    let (what, name, cmd, key) = match op {
        AccountOp::CancelOauth => {
            if let Some(token) = login.take() {
                token.cancel();
            }
            return "cancelling the login...".into();
        }
        AccountOp::OpenUrl(url) => {
            // The modal only offers an address of the flow; this holds even if something else asks.
            if url.starts_with("https://") || url.starts_with("http://") {
                crate::oauth::open(&url);
            }
            return String::new();
        }
        AccountOp::AddOauth { name, provider } => {
            let token = tokio_util::sync::CancellationToken::new();
            *login = Some(token.clone());
            cancel = Some(token);
            (
                "login",
                name.clone(),
                AccountCmd::Add(AccountAdd {
                    name,
                    provider,
                    key_stdin: false,
                    env: None,
                    file: None,
                    oauth: true,
                    base_url: None,
                    label: None,
                    region: None,
                    project: None,
                }),
                None,
            )
        }
        AccountOp::Test(name) => ("test", name.clone(), AccountCmd::Test { name }, None),
        AccountOp::Disable(name) => ("disable", name.clone(), AccountCmd::Disable { name }, None),
        AccountOp::Remove(name) => ("remove", name.clone(), AccountCmd::Remove { name }, None),
        AccountOp::Add {
            name,
            provider,
            key,
        } => (
            "add",
            name.clone(),
            AccountCmd::Add(AccountAdd {
                name,
                provider,
                key_stdin: true,
                env: None,
                file: None,
                oauth: false,
                base_url: None,
                label: None,
                region: None,
                project: None,
            }),
            Some(key),
        ),
    };
    let (paths, project_settings, redactor) = (
        paths.clone(),
        project_settings.to_path_buf(),
        redactor.clone(),
    );
    let shown = format!(
        "{} {name}...",
        match what {
            "add" => "verifying",
            "login" => "logging in",
            w => w,
        }
    );
    let provider_login = cancel.is_some().then(|| (tx.clone(), name.clone()));
    std::thread::spawn(move || {
        let mut out = Lines {
            all: Vec::new(),
            sent: 0,
            to: provider_login,
            redactor: redactor.clone(),
        };
        // The only copy of the key outside the keychain: wiped when the thread is done with it.
        let bytes = zeroize::Zeroizing::new(
            key.map(|k| k.expose().clone().into_bytes())
                .unwrap_or_default(),
        );
        let mut stdin: &[u8] = &bytes;
        let mut io = Io {
            paths: paths.clone(),
            keychain: Arc::new(crate::keychain::OsKeychain),
            factories: crate::providers::os_factories(&redactor),
            env: Arc::new(|v| std::env::var(v).ok()),
            redactor: redactor.clone(),
            // The browser is opened by `o` in the modal, and there is no stdin to paste on.
            oauth: match &cmd {
                AccountCmd::Add(a) if a.oauth => {
                    crate::oauth::definition(&a.provider, None).map(|def| {
                        let mut login = crate::oauth::Login::new(def);
                        login.redactor = redactor.clone();
                        Arc::new(login) as Arc<dyn busfactory_core::OAuthFlow>
                    })
                }
                _ => None,
            },
            cancel,
            stdin: &mut stdin,
            prompt: None,
            out: &mut out,
        };
        let ran = account::run(&cmd, false, &mut io);
        // A browser login printed its address and code for the modal; only the last line is the result.
        let said = String::from_utf8_lossy(&out.all);
        let line = if what == "login" {
            said.lines().last().unwrap_or_default().trim().to_owned()
        } else {
            said.trim().replace('\n', "  ")
        };
        let (ok, mut text) = match ran {
            Ok(_) if line.is_empty() => (true, format!("{what} {name}: done")),
            Ok(_) => (true, line),
            Err(e) => (false, format!("failed: {e}")),
        };
        // The accounts changed: the new set is usable by the next pick, and the screens show it.
        if ok && what != "test" {
            match crate::startup::reload_accounts(
                &paths,
                &project_settings,
                &crate::providers::os_factories(&redactor),
            ) {
                Ok((registry, accounts, defaults)) => {
                    if let Some(Err(why)) = launcher
                        .as_ref()
                        .map(|l| l.set_accounts(registry, &accounts, &defaults))
                    {
                        text.push_str(&format!(" (this session keeps the built-in fake: {why})"));
                    }
                    let _ = tx.blocking_send(Msg::AccountsReloaded { accounts });
                }
                Err(e) => text.push_str(&format!(" (could not reload the accounts: {e})")),
            }
        }
        let text = redactor.redact(&text).into_owned();
        let _ = tx.blocking_send(Msg::AccountOpDone {
            op: what.to_owned(),
            account: name,
            ok,
            text,
        });
    });
    shown
}

/// The thread's `out`: keeps everything for the final line and, for a browser login, sends each
/// finished line to the login modal as it is written (a `try_send`, since the flow writes from
/// inside its runtime). The lines are redacted like every other text that leaves the thread.
struct Lines {
    all: Vec<u8>,
    sent: usize,
    to: Option<(tokio::sync::mpsc::Sender<Msg>, String)>,
    redactor: Redactor,
}

impl std::io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.all.extend_from_slice(bytes);
        while let Some(end) = self.all[self.sent..].iter().position(|c| *c == b'\n') {
            if let Some((tx, account)) = &self.to {
                let line = String::from_utf8_lossy(&self.all[self.sent..self.sent + end]);
                let line = self.redactor.redact(&line).into_owned();
                let _ = tx.try_send(Msg::AccountPrompt {
                    account: account.clone(),
                    line,
                });
            }
            self.sent += end + 1;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The session's control socket for `busfactory mcp --session` (#274), served on `rt`: what a client
/// sends reaches the loop through `opts.remote`. A socket that cannot be opened is a line in the
/// log and a line on the screen, not a reason to refuse the session.
#[cfg(unix)]
fn control(
    ctx: &Ctx,
    id: &str,
    dir: &Path,
    rt: &tokio::runtime::Runtime,
    opts: &mut Options,
    app: &mut busfactory_core::App<busfactory_graph::mini::MiniGraph>,
) -> Option<busfactory_control::Endpoint> {
    let info = serde_json::json!({
        "id": id,
        "pid": std::process::id(),
        "cwd": tilde(&ctx.cwd, std::env::var("HOME").ok().as_deref()),
        "lead": ctx.global.driver.as_deref().unwrap_or("lead"),
        "model": ctx.global.model,
        "started": busfactory_core::persist::time::rfc3339(std::time::SystemTime::now()),
    });
    let opened = busfactory_control::Endpoint::open(dir, id, &info).and_then(|mut ep| {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let _in = rt.enter();
        ep.serve(tx, ctx.redactor.clone())?;
        opts.remote = Some(rx);
        opts.remote_kick = Some(ep.kick_handle());
        Ok(ep)
    });
    opts.remote_permission = ctx.global.control_permission;
    opts.remote_attach = (ctx.global.control_attach, ctx.global.control_present);
    match opened {
        Ok(ep) => Some(ep),
        Err(e) => {
            tracing::warn!("no control socket for this session: {e}");
            // The log line is for the file; the session's own screen says it too, so a missing
            // socket is never silent. The reducer logs `io error in <context>`.
            // A path under the home directory is shown with `~`, like the prompt's directory.
            let why = match std::env::var("HOME") {
                Ok(home) if !home.is_empty() => e.to_string().replace(&home, "~"),
                _ => e.to_string(),
            };
            let _ = app.step(Msg::IoError {
                context: format!(
                    "control socket, so `busfactory mcp` will not find this session: {why}"
                ),
                error: String::new(),
            });
            None
        }
    }
}

/// Returns the process exit code.
pub fn run(
    global: Global,
    prompt: Option<String>,
    redactor: Redactor,
    depot: busfactory_tui::depot::Setup,
) -> Result<u8, BusfactoryError> {
    let args = RunArgs {
        prompt,
        ..RunArgs::default()
    };
    let mut ctx = Ctx::new(global, args, redactor);
    ctx.interactive = true;
    let started = startup::start(startup::interactive_stops(), &mut ctx)?;
    let driven = drive(&mut ctx, depot);
    // The end of the session's continuity work (a transfer if the logbook changed, the index)
    // needs the runtime, so it comes before the stops stop.
    crate::continuity::end(&mut ctx);
    let stopped = startup::stop(started, &mut ctx);
    driven?;
    stopped?;
    Ok(0)
}

fn drive(ctx: &mut Ctx, depot: busfactory_tui::depot::Setup) -> Result<(), BusfactoryError> {
    let (Some(loaded), Some(paths)) = (ctx.loaded.as_ref(), ctx.paths.as_ref()) else {
        return Err(not_ready("config"));
    };
    let keys_toml = std::fs::read_to_string(paths.config.join("keys.toml")).ok();
    let (opts, warnings) = options(
        &ctx.global,
        &loaded.config,
        paths,
        keys_toml.as_deref(),
        &ctx.prompt,
        &Env::from_process(&ctx.cwd),
    );
    for w in warnings {
        eprintln!("busfactory: warning: {w}");
    }
    let (Some(rt), Some(mut app)) = (ctx.rt.as_ref(), ctx.app.take()) else {
        return Err(not_ready("runtime"));
    };
    let mut opts = opts;
    opts.stops = ctx.attached_stops.take();
    opts.attach_pool = ctx.attach_pool.take();
    opts.live = ctx.journeys.clone();
    if let Some(mut signals) = ctx.signals.take() {
        let ending = tokio_util::sync::CancellationToken::new();
        opts.ending = Some(ending.clone());
        rt.spawn(async move {
            while signals.recv().await != crate::signals::Signal::Stop {}
            ending.cancel();
        });
    }
    // What the runs the orchestrator starts say arrives here, and the first prompt starts the
    // lead through the launcher like any other run.
    opts.msgs = ctx.rx.take();
    if let (Some(orch), Some(launcher)) = (ctx.orch.clone(), ctx.launcher.clone()) {
        // The next `assign_driver` offers the new roster and starts from it.
        opts.watch = Some(Box::new(move |m| {
            if let Msg::DriversReloaded { defs, .. } = m {
                orch.set_roster(Roster::of(defs.iter()));
                launcher.reload(defs);
            }
        }));
    }
    if ctx.global.verbose > 0 {
        opts.mem = Some(busfactory_core::mem::rss_mib);
    }
    // The routes on disk: the prompt's `/fix` family reads their names, and `/route list`,
    // `show` and `save` work on these directories.
    let routes = busfactory_tui::routes::RouteFiles {
        dirs: busfactory_core::route::dirs(&ctx.cwd, Some(&paths.config)),
        cap: loaded.config.limits.result_max_bytes,
        redactor: ctx.redactor.clone(),
    };
    app.step(Msg::RoutesLoaded {
        rows: busfactory_core::route::rows(&routes.dirs),
        shown: None,
        said: None,
    })?;
    opts.routes = Some(routes);
    // `/runs` reads the recorded runs of external CLIs where `busfactory runs` does.
    opts.recorded = Some(paths.state.join("traces"));
    #[cfg(unix)]
    {
        opts.sessions = Some(busfactory_tui::sessions::Setup {
            state: paths.state.clone(),
            config: busfactory_tap::Env::claude_config_from_env(),
            codex: busfactory_tap::codex::Codex::home_from_env(),
            others: busfactory_tap::others::Other::from_env(),
            redactor: ctx.redactor.clone(),
        });
    }
    count_session(&paths.state);
    opts.depot = Some(depot);
    // Permission answers and messages reach the run that is waiting through its mailbox. The
    // map of which run asked is kept from what the runs say.
    let route_tool = ctx.route_tool.clone();
    // Ends a route that runs without a lead when the session does.
    let stop = tokio_util::sync::CancellationToken::new();
    opts.leadless = route_tool.clone().map(|t| (t, stop.clone()));
    let author = ctx.launcher.clone().map(|launcher| {
        let session = ctx
            .session
            .as_ref()
            .map(|s| s.id.to_string())
            .unwrap_or_default();
        Arc::new(crate::author::Author::new(
            ctx.author.clone(),
            launcher,
            ctx.cwd.clone(),
            session,
        ))
    });
    if let Some(orch) = ctx.orch.clone() {
        let asked: Arc<std::sync::Mutex<HashMap<PermissionId, ShiftId>>> = Arc::default();
        let seen = asked.clone();
        let lead: Arc<std::sync::Mutex<Option<ShiftId>>> = Arc::default();
        let lead_seen = lead.clone();
        let mut inner = opts.watch.take();
        opts.watch = Some(Box::new(move |m| {
            if let Some(f) = inner.as_mut() {
                f(m);
            }
            match m {
                Msg::PermissionNeeded { request } => {
                    seen.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(request.id, request.shift);
                }
                Msg::ShiftStarted {
                    shift: run,
                    role: busfactory_core::Role::Lead,
                    ..
                } => {
                    *lead_seen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(*run);
                }
                _ => {}
            }
        }));
        let o = orch.clone();
        let session_stop = stop.clone();
        opts.user = Some(Box::new(move |m| match m {
            Msg::Command(busfactory_core::Command::Permission { id, decision }) => {
                let run = asked
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(id);
                if let Some(mail) = run.and_then(|r| o.mailbox(r)) {
                    let _ = mail.try_send(ShiftMail::Permission {
                        id: *id,
                        decision: *decision,
                    });
                }
            }
            Msg::Command(busfactory_core::Command::SendMessage { shift: run, text }) => {
                let _ = o.message(*run, text.clone());
            }
            // `/route new <goal>` and `edit`: the lead assigns to the route author in the
            // foreground at its next turn boundary, so the draft comes back to it as data. The
            // task is the server's `author_route` prompt when the server has one. `--write`
            // starts the write child for this run (see `author.rs`).
            Msg::Command(busfactory_core::Command::RouteAuthor { goal, write, edit }) => {
                let run = *lead
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let (Some(mail), Some(author)) = (run.and_then(|r| o.mailbox(r)), author.clone())
                {
                    let (goal, edit, write, orch) = (goal.clone(), edit.clone(), *write, o.clone());
                    tokio::spawn(async move {
                        match author.assign(&goal, write, edit.as_deref()).await {
                            Ok(call) => {
                                let _ = mail
                                    .send(ShiftMail::Call {
                                        tool: "assign_driver".into(),
                                        input: call,
                                    })
                                    .await;
                            }
                            Err(why) => orch.send_later(Msg::IoError {
                                context: format!("route author: {why}"),
                                error: String::new(),
                            }),
                        }
                    });
                }
            }
            // `/route run <name> <input>` and the shorthands: the lead makes the `route`
            // call at its next turn boundary, so the stops are cards under it.
            // With no lead running the route tool takes it directly: a route made only of
            // attached stops needs none (#530), and any other is refused on the log.
            Msg::Command(busfactory_core::Command::Route { name, input }) => {
                let run = *lead
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let beside = route_tool.clone().filter(|t| t.runs_beside(name));
                if let Some(tool) = beside {
                    tool.run_without_lead(name, input, &session_stop);
                } else if let Some(mail) = run.and_then(|r| o.mailbox(r)) {
                    let call = serde_json::json!({"name": name, "input": input});
                    let _ = mail.try_send(ShiftMail::Call {
                        tool: "route".into(),
                        input: call,
                    });
                } else if let Some(tool) = route_tool.clone() {
                    tool.run_without_lead(name, input, &session_stop);
                }
            }
            // A prompt typed while the lead runs is a message to it; slash commands are not.
            Msg::SubmitPrompt { text } if !text.starts_with('/') => {
                let run = *lead
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(run) = run.filter(|r| o.is_live(*r)) {
                    let _ = o.message(run, text.clone());
                }
            }
            _ => {}
        }));
    }
    opts.writer = ctx.writer.take();
    opts.runs_dir = ctx.session.as_ref().map(|s| s.dir.join("runs"));
    let (g, r) = (paths.clone(), ctx.redactor.clone());
    let project_settings =
        busfactory_core::persist::paths::project_dir(&ctx.cwd).join("settings.toml");
    let launcher = ctx.launcher.clone();
    let mut login = None;
    opts.account = Some(Box::new(move |op, tx| {
        account_op(
            op,
            tx,
            &g,
            &project_settings,
            &r,
            launcher.clone(),
            &mut login,
        )
    }));
    // Held until the loop ends: dropping it closes the socket and removes its files.
    #[cfg(unix)]
    let id = ctx.session.as_ref().map(|s| s.id.to_string());
    #[cfg(unix)]
    let _control = match id {
        Some(id) if !ctx.global.no_control => {
            let dir = busfactory_control::default_runtime_dir();
            control(ctx, &id, &dir, rt, &mut opts, &mut app)
        }
        _ => None,
    };
    // No socket here, so the switches have nothing to switch on. The screen says so.
    #[cfg(not(unix))]
    if ctx.global.control_attach
        || ctx.global.control_present
        || ctx.global.control_permission
        || !opts.control.mcp_allow.is_empty()
    {
        let _ = app.step(Msg::IoError {
            context: "the control switches (--control-* and [control]) need the control socket, which this platform does not have".into(),
            error: String::new(),
        });
    }
    #[cfg(unix)]
    debug_assert!(
        !busfactory_supervisor::pty::ScreenBuffer::any_yet(),
        "the terminal UI installs its panic hook before the first screen buffer"
    );
    let ran = rt.block_on(busfactory_tui::app::run(app, opts));
    if let Some(journeys) = &ctx.journeys {
        let going = |j: &busfactory_core::live::Journey| {
            let ended = |s: &busfactory_core::live::CliState| {
                matches!(s, busfactory_core::live::CliState::Ended { .. })
            };
            j.clis.values().filter(|c| !ended(&c.state)).count()
        };
        let clis: usize = journeys.snapshot().values().map(going).sum();
        if clis > 0 {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "busfactory: stopping {clis} live CLIs, which can take a few seconds"
            );
        }
        rt.block_on(journeys.quit());
    }
    stop.cancel();
    if let Some(orch) = &ctx.orch {
        orch.cancel_all();
    }
    ran
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::cli::Cli;

    fn global(args: &[&str]) -> Global {
        let mut argv = vec!["busfactory"];
        argv.extend(args);
        Cli::parse_from(argv).global
    }

    fn paths() -> Paths {
        Paths::resolve(|k| match k {
            "HOME" => Some("/home/me".into()),
            _ => None,
        })
        .unwrap()
    }

    fn build(args: &[&str], cfg: &Config, env: &Env) -> (Options, Vec<String>) {
        options(&global(args), cfg, &paths(), None, "", env)
    }

    #[test]
    fn the_mouse_is_on_unless_the_config_or_the_flag_says_otherwise() {
        let env = Env::default();
        let mut cfg = Config::default();
        assert!(build(&[], &cfg, &env).0.mouse);
        assert!(!build(&["--no-mouse"], &cfg, &env).0.mouse);
        cfg.ui.mouse = false;
        assert!(!build(&[], &cfg, &env).0.mouse);
    }

    #[test]
    fn theme_ascii_and_colour_come_from_flags_config_and_environment() {
        let cfg = Config::default();
        let truecolor = Env {
            colorterm: Some("truecolor".into()),
            ..Env::default()
        };
        let (o, _) = build(&[], &cfg, &truecolor);
        assert_eq!(o.theme, Theme::recording());
        let (o, _) = build(&["--theme", "light", "--ascii"], &cfg, &truecolor);
        assert!(o.theme.ascii);
        assert_eq!(o.theme.bg, Theme::light().bg);
        // Without COLORTERM the hex colours become palette indices.
        let (o, _) = build(&[], &cfg, &Env::default());
        assert_eq!(o.theme, Theme::recording().to_256());
        let no_color = Env {
            no_color: Some("1".into()),
            ..truecolor
        };
        assert!(build(&[], &cfg, &no_color).0.theme.mono);
    }

    #[test]
    fn keys_prompt_and_state_file_are_settled() {
        let mut cfg = Config::default();
        cfg.keys.insert("stop_shift".into(), "X".into());
        cfg.keys.insert("nonsense".into(), "z".into());
        let env = Env {
            home: Some("/home/me".into()),
            cwd: PathBuf::from("/home/me/app"),
            args: vec![
                "/usr/bin/busfactory".into(),
                "--model".into(),
                "sonnet".into(),
            ],
            ..Env::default()
        };
        let (o, warnings) = options(&global(&[]), &cfg, &paths(), None, "", &env);
        assert_eq!(o.prompt.cwd, "~/app");
        assert_eq!(o.prompt.text, "");
        assert_eq!(o.prompt.placeholder, "busfactory --model sonnet");
        assert_eq!(
            o.layout_file,
            Some(PathBuf::from("/home/me/.local/state/busfactory/ui.toml"))
        );
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("unknown action `nonsense`"),
            "{warnings:?}"
        );
        assert_eq!(o.hz, 30);
    }

    #[test]
    fn the_log_height_and_the_hooks_come_from_config() {
        let mut cfg = Config::default();
        cfg.ui.log_rows = 7;
        let (o, _) = build(&[], &cfg, &Env::default());
        assert_eq!(o.log_rows, 7);
        assert!(o.msgs.is_none() && o.watch.is_none() && o.mem.is_none());
    }

    #[test]
    fn a_home_prefix_only_counts_at_a_path_boundary() {
        assert_eq!(tilde(Path::new("/home/me"), Some("/home/me")), "~");
        assert_eq!(
            tilde(Path::new("/home/mex/app"), Some("/home/me")),
            "/home/mex/app"
        );
        assert_eq!(tilde(Path::new("/srv/app"), None), "/srv/app");
    }

    #[cfg(unix)]
    #[test]
    fn issue_320_a_socket_that_cannot_open_is_said_on_the_screen() {
        use std::os::unix::fs::PermissionsExt;
        let ctx = Ctx::new(Global::default(), RunArgs::default(), Redactor::new());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut opts, _) = build(&[], &Config::default(), &Env::default());
        let mut app = busfactory_core::App::new(
            busfactory_graph::mini::MiniGraph::new(),
            crate::startup::now_ms,
        );
        // A base anyone can rename in and that is not sticky: the open is refused.
        let base = tempfile::tempdir().unwrap();
        std::fs::set_permissions(base.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let dir = base.path().join("busfactory").join("sessions");
        let ep = control(
            &ctx,
            "01JCSCREEN0000000000000000",
            &dir,
            &rt,
            &mut opts,
            &mut app,
        );
        assert!(ep.is_none());
        let log = format!("{:?}", app.store.log_rows(1_000));
        assert!(
            log.contains("control socket"),
            "the screen's log says nothing: {log}"
        );
        assert!(opts.remote.is_none());
    }
}
