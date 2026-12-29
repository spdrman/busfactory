mod buffer;
mod helper;
mod hook;
mod live;
mod meter;
mod settings;
mod term;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use busfactory_core::live::{
    CliEnd, CliError, CliEvent, CliHost, CliLaunch, LiveCli, PermissionMode, SessionStart, Signal,
    Watch,
};
use rustix::process::{kill_process_group, Pid, Signal as Sig};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::cli::{bounded_env, parse_help, MIN_VERSION};
use crate::descendants::Tracker;
use live::{accept_hooks, read_terminal, PtyCli, Shared};
use meter::Meter;

pub use buffer::ScreenBuffer;
#[cfg(target_os = "linux")]
pub(crate) use helper::parse;
pub use helper::{run as run_helper, MARKER as HELPER_MARKER};
pub use hook::{run as run_hook, MARKER as HOOK_MARKER};

const HISTORY_LINES: usize = 1000;
const STARTUP_OVERDUE: Duration = Duration::from_secs(20);
const PROBE_LIMIT: Duration = Duration::from_secs(15);
const READER_GIVE_UP: Duration = Duration::from_secs(5);
const REQUIRED_FLAGS: [&str; 7] = [
    "--session-id",
    "--resume",
    "--permission-mode",
    "--settings",
    "--mcp-config",
    "--strict-mcp-config",
    "--allowedTools",
];

pub struct HookLine {
    pub cli: Uuid,
    pub body: Vec<u8>,
}

pub struct PtyHost {
    pub lines: Option<mpsc::Sender<HookLine>>,
    helper: PathBuf,
    dir: PathBuf,
}

impl PtyHost {
    pub fn new(helper: PathBuf, dir: PathBuf) -> Self {
        Self {
            lines: None,
            helper,
            dir,
        }
    }
}

fn refused(why: impl std::fmt::Display) -> CliError {
    CliError::Refused(why.to_string())
}

async fn flags(launch: &CliLaunch) -> Result<BTreeSet<String>, CliError> {
    let mut answers = Vec::new();
    for flag in ["--version", "--help"] {
        let mut probe = tokio::process::Command::new(&launch.exe);
        probe
            .arg(flag)
            .env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&launch.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let child = {
            let _spawning = term::SPAWN.lock().unwrap_or_else(PoisonError::into_inner);
            probe.spawn()
        }
        .map_err(|e| refused(format!("{} does not start: {e}", launch.exe.display())))?;
        let out = tokio::time::timeout(PROBE_LIMIT, child.wait_with_output())
            .await
            .map_err(|_| refused(format!("{flag} of the CLI did not answer")))?
            .map_err(|e| refused(format!("{flag} of the CLI failed: {e}")))?;
        answers.push(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let found = parse_help(&answers[0], &answers[1]).map_err(refused)?;
    if found.version < MIN_VERSION {
        return Err(refused(format!(
            "the CLI is too old for live use: {:?}",
            found.version
        )));
    }
    Ok(found.flags)
}

#[async_trait::async_trait]
impl CliHost for PtyHost {
    async fn start(
        &self,
        launch: CliLaunch,
        events: mpsc::Sender<CliEvent>,
    ) -> Result<Arc<dyn LiveCli>, CliError> {
        if !launch.exe.is_absolute() {
            return Err(refused("the CLI is not given by an absolute path"));
        }
        let named: Vec<(&str, &str)> = launch
            .env
            .iter()
            .filter(|(k, _)| k != "PATH")
            .map(|(k, v)| Ok((k.to_str().ok_or("a name")?, v.to_str().ok_or("a value")?)))
            .collect::<Result<_, &str>>()
            .map_err(|what| refused(format!("{what} of the environment is not text")))?;
        bounded_env(std::iter::empty(), &[], &named).map_err(refused)?;

        let offered = flags(&launch).await?;
        let mut needed = REQUIRED_FLAGS.to_vec();
        needed.extend(launch.model.as_ref().map(|_| "--model"));
        needed.extend(launch.tools.as_ref().map(|_| "--tools"));
        needed.extend((!launch.denied_tools.is_empty()).then_some("--disallowedTools"));
        needed.extend((!launch.instructions.trim().is_empty()).then_some("--append-system-prompt"));
        if let Some(missing) = needed.iter().find(|f| !offered.contains(**f)) {
            return Err(refused(format!("the CLI has no {missing} flag")));
        }

        let folder = self.dir.join(&launch.cli.simple().to_string()[20..]);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .and_then(|()| std::fs::DirBuilder::new().mode(0o700).create(&folder))
            .map_err(|e| refused(format!("the folder of the CLI: {e}")))?;
        let started = self.spawn(&launch, &folder, events).await;
        if started.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        started
    }
}

impl PtyHost {
    async fn spawn(
        &self,
        launch: &CliLaunch,
        folder: &std::path::Path,
        events: mpsc::Sender<CliEvent>,
    ) -> Result<Arc<dyn LiveCli>, CliError> {
        let socket = folder.join("h.sock");
        let command = format!(
            "{} {} {}",
            settings::quote(&self.helper),
            HOOK_MARKER,
            settings::quote(&socket)
        );
        let settings = settings::write(folder, &command)
            .map_err(|e| refused(format!("the settings file: {e}")))?;
        let listener = UnixListener::bind(&socket)
            .map_err(|e| refused(format!("the hook socket {}: {e}", socket.display())))?;

        let mode = match launch.permission_mode {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::DontAsk => "dontAsk",
        };
        let (session_flag, session) = match launch.session {
            SessionStart::New(id) => ("--session-id", id),
            SessionStart::Resume(id) => ("--resume", id),
        };
        let mut argv: Vec<OsString> = vec![
            session_flag.into(),
            session.to_string().into(),
            "--permission-mode".into(),
            mode.into(),
            "--settings".into(),
            settings.into(),
            "--mcp-config".into(),
            launch.mcp_config.clone().into(),
            "--strict-mcp-config".into(),
        ];
        if !launch.allowed_tools.is_empty() {
            argv.push("--allowedTools".into());
            argv.push(launch.allowed_tools.join(",").into());
        }
        if let Some(tools) = &launch.tools {
            argv.push("--tools".into());
            argv.push(tools.join(",").into());
        }
        if !launch.denied_tools.is_empty() {
            argv.push("--disallowedTools".into());
            argv.push(launch.denied_tools.join(",").into());
        }
        if !launch.instructions.trim().is_empty() {
            argv.push("--append-system-prompt".into());
            argv.push(launch.instructions.clone().into());
        }
        if let Some(model) = &launch.model {
            argv.push("--model".into());
            argv.push(model.into());
        }

        let (master, mut child) = {
            let _spawning = term::SPAWN.lock().unwrap_or_else(PoisonError::into_inner);
            let (master, slave) = term::open_pair(launch.cols, launch.rows)
                .map_err(|e| CliError::Terminal(e.to_string()))?;
            let stream = |slave: &std::os::fd::OwnedFd| {
                slave
                    .try_clone()
                    .map(Stdio::from)
                    .map_err(|e| CliError::Terminal(e.to_string()))
            };
            let child = std::process::Command::new(&self.helper)
                .arg(HELPER_MARKER)
                .arg(std::process::id().to_string())
                .arg(&launch.exe)
                .args(&argv)
                .env_clear()
                .envs(launch.env.iter().map(|(k, v)| (k, v)))
                .current_dir(&launch.cwd)
                .stdin(stream(&slave)?)
                .stdout(stream(&slave)?)
                .stderr(stream(&slave)?)
                .spawn()
                .map_err(|e| refused(format!("the pty helper does not start: {e}")))?;
            (Arc::new(master), child)
        };
        let pid = child.id();

        let (SessionStart::New(id) | SessionStart::Resume(id)) = launch.session;
        let var = |name: &str| launch.env.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let claude_home = var("CLAUDE_CONFIG_DIR").map_or_else(
            || PathBuf::from(var("HOME").cloned().unwrap_or_default()).join(".claude"),
            PathBuf::from,
        );
        let shared = Arc::new(Shared {
            meter: Mutex::new(Meter::new(claude_home, launch.cwd.clone())),
            lines: self.lines.clone(),
            cli: launch.cli,
            watch: Mutex::new(Watch::new(id)),
            order: tokio::sync::Mutex::new(()),
            parser: Mutex::new(ScreenBuffer::new(launch.rows, launch.cols, HISTORY_LINES)),
            revision: AtomicU64::new(0),
            events,
            hook_seq: AtomicU64::new(0),
            last_output: Mutex::new(Instant::now()),
            stopped: AtomicBool::new(false),
        });
        let tracker = Arc::new(Tracker::start(pid));
        let reader = std::thread::spawn({
            let (master, shared) = (master.clone(), shared.clone());
            move || read_terminal(master, shared)
        });
        let hooks = tokio::spawn(accept_hooks(listener, shared.clone(), pid));
        let overdue = tokio::spawn({
            let shared = shared.clone();
            async move {
                tokio::time::sleep(STARTUP_OVERDUE).await;
                shared.signal(Signal::StartupOverdue).await;
            }
        });
        tokio::spawn({
            let (shared, tracker, folder) = (shared.clone(), tracker.clone(), folder.to_path_buf());
            async move {
                let status = tokio::task::spawn_blocking(move || child.wait()).await;
                overdue.abort();
                hooks.abort();
                let _ = tokio::join!(overdue, hooks);
                let group = i32::try_from(pid).ok().and_then(Pid::from_raw);
                let _ = tokio::task::spawn_blocking({
                    let tracker = tracker.clone();
                    move || {
                        if let Some(group) = group {
                            let _ = kill_process_group(group, Sig::KILL);
                        }
                        tracker.kill_all();
                    }
                })
                .await;
                tracker.finish().await;
                let _ = tokio::task::spawn_blocking(move || {
                    let began = Instant::now();
                    while !reader.is_finished() && began.elapsed() < READER_GIVE_UP {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    if reader.is_finished() {
                        let _ = reader.join();
                    }
                })
                .await;
                let _ = std::fs::remove_dir_all(&folder);
                let end = match status {
                    _ if shared.stopped.load(std::sync::atomic::Ordering::Relaxed) => {
                        CliEnd::Stopped
                    }
                    Ok(Ok(status)) => match (status.code(), status.signal()) {
                        (Some(code), _) => CliEnd::Exited { code },
                        (None, Some(signal)) => CliEnd::Signalled { signal },
                        (None, None) => CliEnd::Lost,
                    },
                    _ => CliEnd::Lost,
                };
                shared.signal(Signal::Ended(end)).await;
            }
        });
        Ok(Arc::new(PtyCli {
            pid,
            shared,
            master,
            typing: tokio::sync::Mutex::new(()),
            tracker,
        }))
    }
}
