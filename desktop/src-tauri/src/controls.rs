//! Starting, carrying on, approving and cancelling workflow runs (#312). The one program this host
//! starts for that is the installed `busfactory`, so a run from the app goes through the same
//! scheduler, journal and extension sandbox as one from a terminal. The webview chooses a workflow
//! from the list, types the task and answers what a run is held for; every argument is built here
//! and checked against what is on disk at that moment. The other thing started is an installed
//! extension's CLI with `--version` and `--help`, through the extension sandbox.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

use busfactory_bridge::controls::{self, CapabilityDto, ControlsDto, Dirs, LaunchDto, ProbeDto};
use busfactory_core::workflow::host::saved;
use busfactory_extension::negotiate::Verdict;
use busfactory_extension::policy::Policy;
use busfactory_extension::sandbox::{prepare, Grant};
use busfactory_extension::store::Store;
use busfactory_supervisor::Limits;
use serde::Deserialize;
use uuid::Uuid;

/// The most task text a start takes.
pub const MAX_TASK_BYTES: usize = 32 * 1024;
/// The most runs this app has going at once.
const MAX_RUNNING: usize = 4;

/// What the person says to a held run.
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// Yes to what `step` is held for. `holds` is what the person was shown.
    Approve { step: String, holds: Vec<String> },
    /// Whether a step that was cut off did happen.
    Reconcile { step: String, applied: bool },
}

struct Launch {
    child: Child,
    workflow: String,
    /// The run it was asked to carry on.
    resumed: Option<Uuid>,
    log: PathBuf,
}

pub struct Controls {
    pub dirs: Dirs,
    /// The `busfactory` binary, or why there is none.
    cli: Result<PathBuf, String>,
    /// Where each launch's error output goes.
    logs: PathBuf,
    launches: Mutex<Vec<Launch>>,
}

/// The installed `busfactory`: next to this program, else on PATH. A file others can write is
/// not run, and neither is one in a directory anyone can write to, where it could be swapped.
pub fn find_cli(
    first: Option<PathBuf>,
    path: Option<std::ffi::OsString>,
) -> Result<PathBuf, String> {
    let on_path = path
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|p| p.is_absolute());
    first
        .into_iter()
        .chain(on_path)
        .map(|dir| dir.join("busfactory"))
        .find(|p| {
            use std::os::unix::fs::PermissionsExt;
            let closed = |p: &std::path::Path| {
                p.parent()
                    .and_then(|d| fs::metadata(d).ok())
                    .is_some_and(|d| d.permissions().mode() & 0o002 == 0)
            };
            // Both ends of a link: where it sits and where it points.
            closed(p)
                && fs::canonicalize(p).is_ok_and(|real| closed(&real))
                && fs::metadata(p).is_ok_and(|m| {
                    let mode = m.permissions().mode();
                    m.is_file() && mode & 0o111 != 0 && mode & 0o022 == 0
                })
        })
        .ok_or_else(|| {
            "the busfactory command is not installed next to the app or on PATH".to_owned()
        })
}

impl Controls {
    pub fn new(dirs: Dirs, cli: Result<PathBuf, String>, logs: PathBuf) -> Self {
        Self {
            dirs,
            cli,
            logs,
            launches: Mutex::default(),
        }
    }

    fn launches(&self) -> MutexGuard<'_, Vec<Launch>> {
        // The list stays usable after a panic: each entry is complete when pushed.
        self.launches.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The run `launch` is on: the one it was asked to carry on, else the one that names its pid.
    fn run_of(&self, launch: &Launch) -> Option<Uuid> {
        launch.resumed.or_else(|| {
            let pid = launch.child.id().to_string();
            fs::read_dir(&self.dirs.runs)
                .ok()?
                .flatten()
                .find(|e| fs::read_to_string(e.path().join("pid")).is_ok_and(|p| p == pid))
                .and_then(|e| Uuid::parse_str(e.file_name().to_str()?).ok())
        })
    }

    pub fn overview(&self) -> ControlsDto {
        let mut ours = BTreeSet::new();
        let launches = self
            .launches()
            .iter_mut()
            .map(|l| {
                let status = l.child.try_wait().ok().flatten();
                let run = self.run_of(l);
                if status.is_none() {
                    ours.extend(run);
                }
                let failed = status.is_some_and(|s| !s.success());
                let message = failed
                    .then(|| fs::read_to_string(&l.log).ok())
                    .flatten()
                    .and_then(|t| {
                        t.lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .map(|l| self.dirs.scrub(l))
                    });
                LaunchDto {
                    workflow: busfactory_trace::view::clean(&l.workflow, 160),
                    run: run.map(|r| r.to_string()),
                    running: status.is_none(),
                    exit_code: status.and_then(|s| s.code()),
                    message,
                }
            })
            .collect();
        let no_cli = self.cli.as_ref().err().map(String::as_str);
        let workflows = controls::workflows(&self.dirs, no_cli);
        let runs = controls::runs(&self.dirs, &workflows, no_cli, &ours);
        ControlsDto {
            project: self.dirs.project.file_name().map_or_else(
                || "none".to_owned(),
                |n| busfactory_trace::view::clean(&n.to_string_lossy(), 160),
            ),
            workflows,
            runs,
            worktrees: controls::worktrees(&self.dirs),
            launches,
        }
    }

    fn spawn(&self, workflow: &str, resumed: Option<Uuid>, args: &[String]) -> Result<(), String> {
        let cli = self.cli.as_ref().map_err(Clone::clone)?;
        let mut launches = self.launches();
        let mut running = 0;
        for l in launches.iter_mut() {
            if l.child.try_wait().ok().flatten().is_none() {
                running += 1;
                if resumed.is_some() && self.run_of(l) == resumed {
                    return Err("this app is already working on that run".to_owned());
                }
            }
        }
        if running >= MAX_RUNNING {
            return Err(format!(
                "{MAX_RUNNING} runs are already going from this app"
            ));
        }
        let failed = |e: std::io::Error| self.dirs.scrub(&format!("busfactory did not start: {e}"));
        busfactory_core::persist::fs::create_private_dir(&self.logs).map_err(failed)?;
        let log = self.logs.join(format!("{}.log", Uuid::now_v7()));
        let child = Command::new(cli)
            .arg("--cwd")
            .arg(&self.dirs.project)
            .arg("workflow")
            .args(args)
            .current_dir(&self.dirs.project)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).map_err(failed)?)
            .spawn()
            .map_err(failed)?;
        launches.push(Launch {
            child,
            workflow: workflow.to_owned(),
            resumed,
            log,
        });
        Ok(())
    }

    /// Starts `workflow`, one the list offers right now, on `task`.
    pub fn start(&self, workflow: &str, task: &str) -> Result<(), String> {
        if task.trim().is_empty() || task == "-" || task.contains('\0') {
            return Err("type the task for the workflow".to_owned());
        }
        if task.len() > MAX_TASK_BYTES {
            return Err(format!("the task is over {MAX_TASK_BYTES} bytes"));
        }
        let no_cli = self.cli.as_ref().err().map(String::as_str);
        let found = controls::workflows(&self.dirs, no_cli)
            .into_iter()
            .find(|w| w.name == workflow)
            .ok_or_else(|| "there is no such workflow".to_owned())?;
        if let Some(why) = found.start_blocked {
            return Err(why);
        }
        // After `--` nothing is read as a flag.
        let args = ["run", "--", workflow, task].map(str::to_owned);
        self.spawn(workflow, None, &args)
    }

    /// Carries run `id` on, with the person's answer when it is held.
    pub fn resume(&self, id: &str, answer: Option<Answer>) -> Result<(), String> {
        let id = Uuid::parse_str(id).map_err(|_| "that is not a run id".to_owned())?;
        let run = self
            .overview()
            .runs
            .into_iter()
            .find(|r| r.id == id.to_string())
            .ok_or_else(|| "there is no such run".to_owned())?;
        let blocked = match answer {
            Some(_) => run.answer_blocked,
            None => run.resume_blocked,
        };
        if let Some(why) = blocked {
            return Err(why);
        }
        let step = |key: &str| {
            run.steps
                .iter()
                .find(|s| s.key == key)
                .ok_or_else(|| "the run has no such step".to_owned())
        };
        let mut args = vec!["resume".to_owned(), id.to_string()];
        match answer {
            None => {}
            Some(Answer::Approve { step: key, holds }) => {
                let held = step(&key)?;
                // One approval answers everything the step is held for, so it has to be what
                // the person read.
                if held.holds.is_empty() || !held.holds.iter().map(|h| &h.id).eq(&holds) {
                    return Err("the step is no longer held for that; look again".to_owned());
                }
                args.push(format!("--approve={key}"));
            }
            Some(Answer::Reconcile { step: key, applied }) => {
                if step(&key)?.status != "requires_reconciliation" {
                    return Err("that step is not waiting to be reconciled".to_owned());
                }
                let flag = if applied {
                    "--applied"
                } else {
                    "--not-applied"
                };
                args.push(format!("{flag}={key}"));
            }
        }
        let (name, _) = saved(&self.dirs.runs, id).map_err(|e| self.dirs.scrub(&e))?;
        self.spawn(&name, Some(id), &args)
    }

    /// Asks the process this app started for run `id` to stop. It records the cancel itself.
    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let id = Uuid::parse_str(id).map_err(|_| "that is not a run id".to_owned())?;
        for l in self.launches().iter_mut() {
            // `try_wait` first: a reaped child's pid may be someone else's by now.
            if l.child.try_wait().ok().flatten().is_none() && self.run_of(l) == Some(id) {
                return i32::try_from(l.child.id())
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
                    .ok_or_else(|| "the process has no usable id".to_owned())
                    .and_then(|pid| {
                        rustix::process::kill_process(pid, rustix::process::Signal::TERM)
                            .map_err(|e| format!("the process did not take the signal: {e}"))
                    });
            }
        }
        Err("this app is not running that run".to_owned())
    }

    /// Runs the installed extension's CLI with `--version` and `--help` and says what it can do.
    pub async fn probe(&self, id: &str) -> ProbeDto {
        let mut out = ProbeDto {
            id: id.to_owned(),
            cli_version: None,
            capabilities: Vec::new(),
            problem: None,
        };
        let found = Policy::load(&self.dirs.policy).and_then(|policy| {
            Store::open(&self.dirs.extensions)
                .resolve(id, &policy)
                .map(|p| (p, policy))
                .map_err(|e| e.to_string())
        });
        let (package, policy) = match found {
            Ok(f) => f,
            Err(e) => {
                out.problem = Some(self.dirs.scrub(&e));
                return out;
            }
        };
        let grant = Grant {
            workdir: self.dirs.project.clone(),
            search_dirs: std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|p| p.is_absolute())
                .collect(),
            parent_env: std::env::vars_os().collect(),
            ceiling: Limits::default(),
            extra_programs: policy.extra_official_clis.clone(),
            os: std::env::consts::OS.to_owned(),
            typed: Default::default(),
        };
        match prepare(&package.manifest, &grant, &[]).await {
            Err(e) => out.problem = Some(self.dirs.scrub(&e.to_string())),
            Ok(p) => {
                out.cli_version = Some(p.probe.version.to_string());
                out.capabilities = p
                    .negotiated
                    .capabilities
                    .iter()
                    .map(|(c, v)| {
                        let (support, reason) = match v {
                            Verdict::Supported => ("supported", None),
                            Verdict::Unsupported(why) => {
                                ("unsupported", Some(self.dirs.scrub(why)))
                            }
                        };
                        CapabilityDto {
                            name: serde_json::to_value(c)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_owned))
                                .unwrap_or_default(),
                            support: support.to_owned(),
                            reason,
                        }
                    })
                    .collect();
            }
        }
        out
    }
}
