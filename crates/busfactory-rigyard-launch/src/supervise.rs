use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::schema::OomEvidence;
use nix::fcntl::{fcntl, FcntlArg, FdFlag};
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::sys::prctl::{set_child_subreaper, set_pdeathsig};
use nix::sys::signal::{kill, killpg, Signal};
use nix::sys::wait::{waitpid, WaitPidFlag, WaitStatus};
use nix::unistd::{getppid, Pid};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::bound::{bound_args, bound_env, pool_size};
use crate::cgroup::{detect, Cgroup, Host};
use crate::jobserver::Jobserver;
use crate::net::connections;
use crate::report::{Ending, Oom, Peaks, Report};
use crate::spec::{LaunchSpec, Level};
use crate::tree::{descendants, Proc};

pub fn code_of(ending: &Ending) -> i32 {
    match ending {
        Ending::Exited { code } => *code,
        Ending::Signaled { signal } | Ending::Terminated { signal } => 128 + signal,
        Ending::MemoryLimit { .. } | Ending::PidsLimit { .. } | Ending::OomKilled { .. } => 137,
        Ending::ClientGone => 129,
        Ending::Refused { .. } => 71,
        Ending::Failed { .. } => 70,
    }
}

fn live(proc_dir: &Path, me: i32) -> Vec<Proc> {
    descendants(proc_dir, me)
        .into_iter()
        .filter(|p| p.state != 'Z')
        .collect()
}

fn reap(root: i32, root_exit: &mut Option<Ending>) {
    while let Ok(status) = waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
        let (pid, ending) = match status {
            WaitStatus::Exited(pid, code) => (pid, Ending::Exited { code }),
            WaitStatus::Signaled(pid, signal, _) => (
                pid,
                Ending::Signaled {
                    signal: signal as i32,
                },
            ),
            WaitStatus::StillAlive => return,
            _ => continue,
        };
        if pid.as_raw() == root {
            *root_exit = Some(ending);
        }
    }
}

fn stop_all(
    proc_dir: &Path,
    me: i32,
    root: i32,
    group: Option<&Cgroup>,
    root_exit: &mut Option<Ending>,
) -> u32 {
    const STOP_ROUNDS: u32 = 1000;
    const KILL_ROUNDS: u32 = 2000;
    let _ = killpg(Pid::from_raw(root), Signal::SIGKILL);
    if let Some(group) = group {
        let _ = group.kill();
    }
    let mut stopped = BTreeSet::new();
    for _ in 0..STOP_ROUNDS {
        let fresh: Vec<Proc> = live(proc_dir, me)
            .into_iter()
            .filter(|p| !stopped.contains(&p.pid))
            .collect();
        if fresh.is_empty() {
            break;
        }
        for p in fresh {
            let _ = kill(Pid::from_raw(p.pid), Signal::SIGSTOP);
            stopped.insert(p.pid);
        }
    }
    for _ in 0..KILL_ROUNDS {
        reap(root, root_exit);
        let tree = live(proc_dir, me);
        if tree.is_empty() {
            break;
        }
        for p in tree {
            let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    reap(root, root_exit);
    u32::try_from(live(proc_dir, me).len()).unwrap_or(u32::MAX)
}

pub fn supervise(spec: &LaunchSpec, report_path: &Path) -> i32 {
    const SAMPLE_MS: u16 = 10;
    let mut report = Report {
        job_id: spec.job_id,
        attempt: spec.attempt,
        reservation_id: spec.reservation_id.clone(),
        level: Level::None,
        required: spec.min_level,
        why_not_hard: Vec::new(),
        systemd: Path::new("/run/systemd/system").exists(),
        nano_cpus: spec.nano_cpus,
        memory_bytes: spec.memory_bytes,
        pids_max: spec.pids_limit(),
        jobs: spec.jobs(),
        applied: None,
        ending: Ending::Failed {
            reason: "no ending recorded".into(),
        },
        args: Vec::new(),
        bound_env: Default::default(),
        peaks: Peaks::default(),
        connections: Vec::new(),
        stragglers: Vec::new(),
        leftover: 0,
        oom: None,
        released: false,
        cgroup: None,
    };
    let mut ledger = None;
    let mut opened = Ok(());
    if let Some(path) = &spec.ledger {
        match Ledger::open(path) {
            Ok(l) => ledger = Some(l),
            Err(e) => opened = Err(format!("cannot open the ledger {}: {e}", path.display())),
        }
    }
    report.ending = 'job: {
        if let Err(reason) = opened {
            break 'job Ending::Refused { reason };
        }
        if let Some(ledger) = ledger.as_ref() {
            match ledger.status(spec.job_id, spec.attempt, spec.now) {
                Ok(Status::Admitted(a)) if a.reservation_id == spec.reservation_id => {}
                Ok(Status::Admitted(_)) => {
                    break 'job Ending::Refused {
                        reason: format!(
                            "job {} attempt {} holds a different reservation than the one given, so nothing starts",
                            spec.job_id, spec.attempt
                        ),
                    }
                }
                Ok(Status::Queued(reason)) => {
                    break 'job Ending::Refused {
                        reason: format!(
                            "job {} attempt {} is not admitted: queued, {} ({})",
                            spec.job_id,
                            spec.attempt,
                            reason,
                            reason.code()
                        ),
                    }
                }
                Ok(other) => {
                    break 'job Ending::Refused {
                        reason: format!(
                            "job {} attempt {} is not admitted: {other:?}",
                            spec.job_id, spec.attempt
                        ),
                    }
                }
                Err(e) => {
                    break 'job Ending::Refused {
                        reason: format!(
                            "job {} attempt {} is not admitted, the ledger says: {e}",
                            spec.job_id, spec.attempt
                        ),
                    }
                }
            }
        }
        let host = Host {
            cgroup_mount: spec.cgroup_mount.clone(),
            proc_dir: spec.proc_dir.clone(),
        };
        let found = detect(&host, spec);
        report.level = found.level;
        report.why_not_hard = found.reasons.clone();
        let shown = if found.reasons.is_empty() {
            "cgroup v2 limits applied".to_owned()
        } else {
            found.reasons.join("; ")
        };
        if std::env::var_os("RIGYARD_LAUNCH_QUIET").is_none() {
            eprintln!("rigyard-launch: protection: {} ({shown})", found.level);
        }
        if found.level < spec.min_level {
            break 'job Ending::Refused {
                reason: format!(
                    "this job needs {} protection and this host gives {}: {shown}. Run it on a host that can, or lower the requirement with --min-level {}",
                    spec.min_level, found.level, found.level
                ),
            };
        }
        let group = found.cgroup;
        if let Some(group) = &group {
            report.applied = Some(group.applied());
            report.cgroup = Some(group.path.display().to_string());
        }
        let events_before = group.as_ref().map(Cgroup::events);
        let tracking = found.level >= Level::Reduced;
        let proc_dir = spec.proc_dir.as_path();
        let me = std::process::id() as i32;

        if let Err(e) = fs::create_dir_all(&spec.workdir) {
            break 'job Ending::Failed {
                reason: format!("cannot create {}: {e}", spec.workdir.display()),
            };
        }
        let mut signals = match Signals::new([SIGTERM, SIGINT, SIGHUP]) {
            Ok(s) => s,
            Err(e) => {
                break 'job Ending::Failed {
                    reason: format!("cannot watch signals: {e}"),
                }
            }
        };
        let inherited = std::env::vars().collect();
        report.args = bound_args(spec.jobs(), &spec.command);
        let pool = pool_size(
            spec.jobs(),
            &bound_env(spec.jobs(), &inherited, None),
            &report.args,
        );
        report.bound_env = bound_env(spec.jobs(), &inherited, Some(pool));
        let jobserver = match Jobserver::create(
            &spec.workdir.join(format!("{}.fifo", spec.name())),
            pool - 1,
        ) {
            Ok(js) => js,
            Err(e) => {
                break 'job Ending::Failed {
                    reason: format!("cannot create the jobserver: {e}"),
                }
            }
        };
        if tracking {
            if let Err(e) = set_child_subreaper(true) {
                break 'job Ending::Failed {
                    reason: format!("cannot become the subreaper: {e}"),
                };
            }
        }
        let mut shim =
            Command::new(std::env::current_exe().unwrap_or_else(|_| "rigyard-launch".into()));
        shim.arg("enter")
            .arg("--parent")
            .arg(me.to_string())
            .arg("--jobserver")
            .arg(jobserver.path());
        if let Some(group) = &group {
            shim.arg("--procs").arg(group.procs_path());
        }
        shim.arg("--").args(&report.args);
        shim.envs(&report.bound_env)
            .env_remove("RIGYARD_LAUNCH_QUIET")
            .stdin(Stdio::null())
            .process_group(0);
        if let Some(cwd) = &spec.cwd {
            shim.current_dir(cwd);
        }
        let root = match shim.spawn() {
            Ok(child) => child.id() as i32,
            Err(e) => {
                let _ = jobserver.remove();
                break 'job Ending::Failed {
                    reason: format!("cannot start the command: {e}"),
                };
            }
        };

        let control = std::io::stdin();
        let mut root_exit: Option<Ending> = None;
        let mut override_ending: Option<Ending> = None;
        let mut received: Option<i32> = None;
        let mut grace = 0u32;
        let mut seen_connections = BTreeSet::new();
        let mut stragglers = BTreeSet::new();
        let mut leftover = 0u32;
        loop {
            let mut watch = [PollFd::new(control.as_fd(), PollFlags::POLLIN)];
            let _ = poll(&mut watch, PollTimeout::from(SAMPLE_MS));
            let gone = watch[0]
                .revents()
                .is_some_and(|r| r.contains(PollFlags::POLLHUP));
            reap(root, &mut root_exit);

            let all = if tracking {
                descendants(proc_dir, me)
            } else {
                Vec::new()
            };
            let tree: Vec<&Proc> = all.iter().filter(|p| p.state != 'Z').collect();
            if tracking {
                report.peaks.observe(&all);
                let mut owners: Vec<(i32, String)> =
                    tree.iter().map(|p| (p.pid, p.comm.clone())).collect();
                owners.push((me, "rigyard-launch".to_owned()));
                seen_connections.extend(connections(proc_dir, &owners));
            }

            for sig in signals.pending() {
                received.get_or_insert(sig);
                let signal = Signal::try_from(sig).unwrap_or(Signal::SIGTERM);
                if tracking {
                    for p in &tree {
                        let _ = kill(Pid::from_raw(p.pid), signal);
                    }
                } else {
                    let _ = killpg(Pid::from_raw(root), signal);
                }
            }

            let finished = root_exit.is_some() && tree.is_empty();
            if received.is_some() {
                grace += 1;
                if finished {
                    break;
                }
                if grace >= spec.grace_samples {
                    leftover = stop_all(proc_dir, me, root, group.as_ref(), &mut root_exit);
                    break;
                }
                continue;
            }
            if gone {
                override_ending = Some(Ending::ClientGone);
                leftover = stop_all(proc_dir, me, root, group.as_ref(), &mut root_exit);
                break;
            }
            if tracking && found.level == Level::Reduced {
                let rss: u64 = tree.iter().map(|p| p.rss_bytes).sum();
                let count = u32::try_from(tree.len()).unwrap_or(u32::MAX);
                if rss > spec.memory_bytes {
                    override_ending = Some(Ending::MemoryLimit {
                        rss_bytes: rss,
                        limit_bytes: spec.memory_bytes,
                    });
                } else if count > spec.pids_limit() {
                    override_ending = Some(Ending::PidsLimit {
                        count,
                        limit: spec.pids_limit(),
                    });
                }
                if override_ending.is_some() {
                    leftover = stop_all(proc_dir, me, root, group.as_ref(), &mut root_exit);
                    break;
                }
            }
            if root_exit.is_some() {
                if !finished {
                    stragglers.extend(tree.iter().map(|p| p.comm.clone()));
                    leftover = stop_all(proc_dir, me, root, group.as_ref(), &mut root_exit);
                }
                break;
            }
        }
        if tracking {
            leftover = stop_all(proc_dir, me, root, group.as_ref(), &mut root_exit);
        } else if root_exit.is_none() {
            let _ = killpg(Pid::from_raw(root), Signal::SIGKILL);
            match waitpid(Pid::from_raw(root), None) {
                Ok(WaitStatus::Exited(_, code)) => root_exit = Some(Ending::Exited { code }),
                Ok(WaitStatus::Signaled(_, signal, _)) => {
                    root_exit = Some(Ending::Signaled {
                        signal: signal as i32,
                    })
                }
                _ => {}
            }
        }
        report.connections = seen_connections.into_iter().collect();
        report.stragglers = stragglers.into_iter().collect();
        report.leftover = leftover;
        let _ = jobserver.remove();

        let mut oom_kills = 0;
        if let (Some(group), Some(before)) = (&group, events_before) {
            let after = group.events();
            oom_kills = after.oom_kill.saturating_sub(before.oom_kill);
            report.oom = Some(Oom {
                job_id: spec.job_id,
                evidence: if oom_kills > 0 {
                    OomEvidence::Proven
                } else {
                    OomEvidence::None
                },
                oom: after.oom.saturating_sub(before.oom),
                oom_kill: oom_kills,
            });
            let _ = group.kill();
            let _ = group.remove();
        }
        if leftover == 0 {
            if let Some(ledger) = ledger.as_mut() {
                report.released = ledger
                    .release(&spec.reservation_id, spec.now)
                    .unwrap_or(false);
            }
        }

        if let Some(ending) = override_ending {
            break 'job ending;
        }
        if let Some(signal) = received {
            break 'job Ending::Terminated { signal };
        }
        if oom_kills > 0 {
            break 'job Ending::OomKilled { kills: oom_kills };
        }
        root_exit.unwrap_or(Ending::Failed {
            reason: "the command left no exit status".into(),
        })
    };
    match &report.ending {
        Ending::Refused { reason } => eprintln!("rigyard-launch: refused: {reason}"),
        Ending::Failed { reason } => eprintln!("rigyard-launch: failed: {reason}"),
        _ => {}
    }
    let text = serde_json::to_string_pretty(&report).unwrap_or_default();
    let tmp = report_path.with_extension("tmp");
    if fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, report_path))
        .is_err()
    {
        return 70;
    }
    code_of(&report.ending)
}

pub fn enter(
    procs: Option<&Path>,
    jobserver: Option<&Path>,
    parent: i32,
    command: &[String],
) -> i32 {
    if let Err(e) = set_pdeathsig(Signal::SIGKILL) {
        eprintln!("rigyard-launch: cannot arm the parent-death signal: {e}");
        return 70;
    }
    if getppid().as_raw() != parent {
        eprintln!("rigyard-launch: the supervisor is already gone");
        return 70;
    }
    if let Some(procs) = procs {
        if let Err(e) = fs::write(procs, std::process::id().to_string()) {
            eprintln!(
                "rigyard-launch: cannot enter the cgroup {}: {e}",
                procs.display()
            );
            return 70;
        }
    }
    if let Some(path) = jobserver {
        let open = || OpenOptions::new().read(true).write(true).open(path);
        let (Ok(first), Ok(second)) = (open(), open()) else {
            eprintln!(
                "rigyard-launch: cannot open the jobserver {}",
                path.display()
            );
            return 70;
        };
        for file in [&first, &second] {
            if fcntl(file.as_fd(), FcntlArg::F_SETFD(FdFlag::empty())).is_err() {
                eprintln!("rigyard-launch: cannot pass the jobserver on");
                return 70;
            }
        }
        if std::os::fd::AsRawFd::as_raw_fd(&first) != 3
            || std::os::fd::AsRawFd::as_raw_fd(&second) != 4
        {
            eprintln!("rigyard-launch: the jobserver did not land on descriptors 3 and 4");
            return 70;
        }
        std::mem::forget((first, second));
    }
    let Some((program, args)) = command.split_first() else {
        return 70;
    };
    let err = Command::new(program).args(args).exec();
    eprintln!("rigyard-launch: cannot start {program}: {err}");
    127
}
