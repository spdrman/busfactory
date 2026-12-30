use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use busfactory_rigyard_launch::spec::Level;
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use serde_json::json;

use crate::drive::{drive, run_foreground, Drive};
use crate::exit::{
    Fail, Res, CANCELLED, DOCTOR, LAUNCH_FAILED, OUTCOME_UNKNOWN, PROTECTION_REFUSED, REFUSED,
    STATE, TIMED_OUT, USAGE, WAIT_EXPIRED,
};
use crate::jobs::{self, SubmitSpec};
use crate::state::{refuse_local_work, State};
use crate::tui::{self, Theme};
use crate::view::{job_view, overview, JobView, Overview};
use crate::{doctor, mcp, remote, route};

#[derive(Parser)]
#[command(
    name = "rigyard",
    about = "Queue, run and watch builds and tests with a bound on what they take from this machine",
    disable_help_subcommand = true
)]
#[cfg_attr(
    not(feature = "client-only"),
    command(version = concat!(env!("CARGO_PKG_VERSION"), " (busfactory)"))
)]
#[cfg_attr(
    feature = "client-only",
    command(version = concat!(env!("CARGO_PKG_VERSION"), " client-only (busfactory)"))
)]
pub struct Cli {
    #[arg(long, global = true, help = "Print JSON instead of text")]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
pub struct Work {
    #[arg(
        long,
        help = "Project name; the name of the working directory by default"
    )]
    project: Option<String>,
    #[arg(long, default_value = "1", help = "CPUs the command may use")]
    cpus: String,
    #[arg(long, default_value = "1GiB", help = "Memory the command may use")]
    memory: String,
    #[arg(long, default_value = "normal", help = "low, normal or high")]
    priority: String,
    #[arg(long, help = "Only run on this host alias")]
    host: Option<String>,
    #[arg(
        long,
        help = "Cancel the job if it waits longer than this many seconds"
    )]
    queue_timeout: Option<u64>,
    #[arg(
        long,
        default_value_t = 86400,
        help = "Execution timeout in seconds, recorded with the job"
    )]
    timeout: u64,
    #[arg(long, help = "Submitting the same key again returns the same job")]
    idempotency_key: Option<String>,
    #[arg(long, help = "Name of the program asking, kept with the job")]
    client: Option<String>,
    #[arg(
        long,
        value_enum,
        default_value = "reduced",
        help = "Refuse to start below this protection level"
    )]
    min_level: Level,
    #[arg(last = true, required = true, value_name = "COMMAND")]
    argv: Vec<String>,
}

#[derive(Args)]
pub struct Submit {
    #[command(flatten)]
    work: Work,
    #[arg(long, help = "Do not start a driver; run rigyard drive ID yourself")]
    no_driver: bool,
}

#[derive(Subcommand)]
pub enum HostsCmd {
    #[command(about = "Probe this machine and record it as the host local")]
    Probe,
    #[command(about = "Change the slots and headroom of a host")]
    Limit {
        alias: String,
        #[arg(long)]
        slots: Option<u32>,
        #[arg(long, help = "CPUs kept free, like 0.5")]
        headroom_cpus: Option<String>,
        #[arg(long, help = "Memory kept free, like 1GiB")]
        headroom_memory: Option<String>,
        #[arg(long, help = "Seconds after which a probe counts as stale")]
        max_probe_age: Option<u64>,
    },
}

#[derive(Subcommand)]
pub enum RouteCmd {
    #[command(about = "Put shims for cargo, pnpm, npm and pytest in a directory you name")]
    Install {
        #[arg(
            long,
            required = true,
            help = "Directory for the shims; it should come first on PATH"
        )]
        shim_dir: PathBuf,
        #[arg(long = "command", help = "Only shim this command; repeat for more")]
        commands: Vec<String>,
        #[arg(long, help = "Add a PATH block to this shell file; repeat for more")]
        shell_rc: Vec<PathBuf>,
        #[arg(
            long,
            help = "Add a PreToolUse hook to this settings file; repeat for more"
        )]
        claude_settings: Vec<PathBuf>,
    },
    #[command(about = "Put every file back the way it was")]
    Uninstall,
    #[command(about = "What is installed and whether the files still match")]
    Status,
    #[command(hide = true)]
    Shim {
        name: String,
        #[arg(last = true)]
        args: Vec<String>,
    },
    #[command(hide = true)]
    Hook,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(about = "Queue a command and print its job id")]
    Submit(Submit),
    #[command(
        about = "Queue a command, wait for a slot and run it with its own output and exit code"
    )]
    Run(Work),
    #[command(hide = true)]
    Drive {
        job: String,
        #[arg(long, value_enum, default_value = "reduced")]
        min_level: Level,
    },
    #[command(about = "Wait for a job and exit with its code")]
    Wait {
        job: String,
        #[arg(long, help = "Give up after this many seconds with exit 232")]
        timeout: Option<u64>,
    },
    #[command(about = "One job, or the queue when no job is named")]
    Status { job: Option<String> },
    #[command(alias = "passengers", about = "Jobs, newest first")]
    List {
        #[arg(long)]
        state: Option<String>,
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    #[command(about = "The combined output of the latest attempt")]
    Logs { job: String },
    #[command(about = "Take a queued job out of the queue or stop a running one")]
    Cancel { job: String },
    #[command(about = "Queue the same command again as a new job")]
    Retry {
        job: String,
        #[arg(
            long,
            help = "Run again although the earlier attempt may already have had effects"
        )]
        acknowledge_unknown: bool,
        #[arg(long)]
        no_driver: bool,
        #[arg(long, value_enum, default_value = "reduced")]
        min_level: Level,
    },
    #[command(about = "Waiting and running jobs with the reason for each wait, and the hosts")]
    Queue,
    #[command(
        alias = "buses",
        about = "Hosts, their slots, free capacity and reservations"
    )]
    Hosts {
        #[command(subcommand)]
        action: Option<HostsCmd>,
    },
    #[command(about = "Ledger events in order")]
    Audit,
    #[command(about = "Counts of jobs, attempts, receipts, held attempts and outcomes")]
    Report,
    #[command(
        about = "Check the state, the launcher, the command word, competing wrappers and the routing"
    )]
    Doctor,
    #[command(about = "Opt-in routing of builds and tests through rigyard")]
    Route {
        #[command(subcommand)]
        action: RouteCmd,
    },
    #[command(about = "The MCP server on stdio")]
    Mcp {
        #[arg(
            long,
            value_delimiter = ',',
            help = "Switch on tools: submit, control, admin"
        )]
        allow: Vec<String>,
    },
    #[command(about = "The status screen")]
    Tui {
        #[arg(long, help = "Print one frame as text and exit")]
        once: bool,
        #[arg(
            long,
            default_value = "80x24",
            help = "Size of the frame with --once, WIDTHxHEIGHT"
        )]
        size: String,
        #[arg(long, value_enum, default_value = "dark")]
        theme: Theme,
    },
}

fn spec_of(work: &Work) -> Res<SubmitSpec> {
    let cwd = std::env::current_dir()?;
    Ok(SubmitSpec {
        argv: work.argv.clone(),
        project: work.project.clone().unwrap_or_else(|| {
            cwd.file_name().map_or_else(
                || "default".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            )
        }),
        cwd: cwd.display().to_string(),
        client: work.client.clone().or_else(|| {
            std::env::var("RIGYARD_CLIENT")
                .ok()
                .filter(|c| !c.is_empty())
        }),
        priority: jobs::parse_priority(&work.priority)?,
        nano_cpus: jobs::parse_cpus(&work.cpus)?,
        memory_bytes: jobs::parse_size(&work.memory)?,
        host: work.host.clone(),
        idempotency_key: work.idempotency_key.clone(),
        queue_timeout: work.queue_timeout,
        timeout: work.timeout,
    })
}

fn describe(view: &JobView) -> String {
    let mut lines = vec![
        format!("job: {}", view.job_id),
        format!("state: {}", view.state),
    ];
    let mut add = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            lines.push(format!("{key}: {value}"));
        }
    };
    add("reason", view.reason.clone());
    add("project", Some(view.project.clone()));
    add("client", view.client.clone());
    add("command", Some(view.command.join(" ")));
    add("resources", Some(format!("{}, {}", view.cpus, view.memory)));
    add("attempts", Some(view.attempts.to_string()));
    add("host", view.host.clone());
    add("protection", view.protection.clone());
    add("exit_code", view.exit_code.map(|c| c.to_string()));
    add("signal", view.signal.map(|s| s.to_string()));
    add("retry_of", view.retry_of.clone());
    add("detail", view.detail.clone());
    for refusal in &view.refusals {
        add("refused", Some(refusal.clone()));
    }
    if view.cancel_requested {
        add("cancel", Some("requested".into()));
    }
    lines.join("\n")
}

fn what_it_waits_for(job: &JobView) -> String {
    job.reason
        .clone()
        .or_else(|| job.refusals.first().cloned())
        .or_else(|| job.detail.clone())
        .unwrap_or_else(|| job.command.join(" "))
}

fn host_lines(view: &Overview) -> Vec<String> {
    let mut lines = Vec::new();
    for host in &view.hosts {
        lines.push(format!(
            "{} ({}): {} of {} slots in use, {} free of {}, {} free of {}",
            host.aliases.join(","),
            host.host_id.chars().take(8).collect::<String>(),
            host.slots_in_use,
            host.slots_limit,
            host.cpus_free,
            host.cpus_total,
            host.memory_free,
            host.memory_total
        ));
        if let Some(blocked) = &host.blocked {
            lines.push(format!("  blocked: {blocked}"));
        }
        for held in &host.reservations {
            lines.push(format!(
                "  holds {} for {} ({}, {})",
                held.job_id, held.project, held.cpus, held.memory
            ));
        }
    }
    lines
}

fn show<T: serde::Serialize>(json_mode: bool, value: &T, text: impl FnOnce() -> String) -> Res<()> {
    let out = if json_mode {
        serde_json::to_string_pretty(value)?
    } else {
        text()
    };
    if !out.is_empty() {
        println!("{out}");
    }
    Ok(())
}

fn started(
    view: &JobView,
    created: bool,
    json_mode: bool,
    no_driver: bool,
    level: Level,
) -> Res<i32> {
    if created && !no_driver && view.state == "queued" {
        jobs::spawn_driver(&view.job_id, level)?;
    }
    let mut value = serde_json::to_value(view)?;
    value["created"] = json!(created);
    show(json_mode, &value, || view.job_id.clone())?;
    if view.state == "refused" {
        for line in &view.refusals {
            eprintln!("rigyard: refused: {line}");
        }
        return Ok(i32::from(REFUSED));
    }
    Ok(0)
}

pub fn main_code(args: Vec<OsString>) -> i32 {
    let first_word = args
        .iter()
        .skip(1)
        .filter_map(|a| a.to_str())
        .find(|a| !a.starts_with('-'));
    let old_name = match first_word {
        Some("passengers") => Some(("passengers", "list")),
        Some("buses") => Some(("buses", "hosts")),
        _ => None,
    };
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(e) => {
            let help = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            let _ = e.print();
            return if help { 0 } else { i32::from(USAGE) };
        }
    };
    if let Some((old, new)) = old_name {
        eprintln!("rigyard: {old} is the old Depot name and will go away; use {new}");
    }
    let outcome = (|| -> Res<i32> {
        let json_mode = cli.json;
        match cli.command {
            Command::Submit(args) => {
                let mut state = State::open()?;
                let (view, created) = jobs::submit(&mut state, &spec_of(&args.work)?)?;
                started(
                    &view,
                    created,
                    json_mode,
                    args.no_driver,
                    args.work.min_level,
                )
            }
            Command::Run(work) => {
                refuse_local_work()?;
                let mut state = State::open()?;
                let spec = spec_of(&work)?;
                match remote::load(spec.host.as_deref())? {
                    Some(config) => remote::run(&mut state, &spec, &config),
                    None => run_foreground(&mut state, &spec, work.min_level),
                }
            }
            Command::Drive { job, min_level } => {
                let mut state = State::open()?;
                let id = jobs::resolve(&state, &job)?;
                drive(
                    &mut state,
                    id,
                    &Drive {
                        min_level,
                        foreground: false,
                    },
                )
            }
            Command::Wait { job, timeout } => {
                let state = State::open()?;
                let id = jobs::resolve(&state, &job)?;
                let (view, terminal) =
                    jobs::wait(&state, id, timeout.map(Duration::from_secs), || false)?;
                if json_mode {
                    show(true, &view, String::new)?;
                }
                if !terminal {
                    eprintln!("rigyard: gave up waiting; the job is still {}", view.state);
                    return Ok(i32::from(WAIT_EXPIRED));
                }
                Ok(match view.state.as_str() {
                    "succeeded" => 0,
                    "command_failed" => view
                        .exit_code
                        .or_else(|| view.signal.map(|s| 128 + s))
                        .unwrap_or(1),
                    "cancelled" => i32::from(CANCELLED),
                    "refused" => i32::from(REFUSED),
                    "rejected" => i32::from(PROTECTION_REFUSED),
                    "timed_out" => i32::from(TIMED_OUT),
                    "infrastructure_failed" => i32::from(LAUNCH_FAILED),
                    "unknown" => i32::from(OUTCOME_UNKNOWN),
                    _ => i32::from(STATE),
                })
            }
            Command::Status { job: Some(job) } => {
                let state = State::open()?;
                let view = job_view(&state, jobs::resolve(&state, &job)?)?;
                show(json_mode, &view, || describe(&view))?;
                Ok(0)
            }
            Command::Status { job: None } | Command::Queue => {
                let state = State::open()?;
                let view = overview(&state, 200)?;
                show(json_mode, &view, || {
                    let mut lines = vec![format!(
                        "queued {}   running {}   held {}   settled {}",
                        view.counts.queued,
                        view.counts.running,
                        view.counts.held,
                        view.counts.settled
                    )];
                    for job in view.jobs.iter().filter(|j| !j.is_over()) {
                        lines.push(format!(
                            "{} {} {} {}",
                            job.job_id,
                            job.state,
                            job.project,
                            what_it_waits_for(job)
                        ));
                    }
                    lines.extend(host_lines(&view));
                    lines.join("\n")
                })?;
                Ok(0)
            }
            Command::List { state: only, limit } => {
                let state = State::open()?;
                let found = jobs::list(&state, only.as_deref(), limit)?;
                show(json_mode, &found, || {
                    found
                        .iter()
                        .map(|j| {
                            format!(
                                "{} {:<14} {:<14} {}",
                                j.job_id,
                                j.state,
                                j.project,
                                what_it_waits_for(j)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })?;
                Ok(0)
            }
            Command::Logs { job } => {
                let state = State::open()?;
                let id = jobs::resolve(&state, &job)?;
                let (bytes, _) = jobs::log_page(&state, id, 0, u64::MAX)?;
                let mut out = std::io::stdout().lock();
                out.write_all(&bytes)?;
                out.flush()?;
                Ok(0)
            }
            Command::Cancel { job } => {
                let mut state = State::open()?;
                let id = jobs::resolve(&state, &job)?;
                let view = jobs::cancel(&mut state, id)?;
                show(json_mode, &view, || describe(&view))?;
                Ok(0)
            }
            Command::Retry {
                job,
                acknowledge_unknown,
                no_driver,
                min_level,
            } => {
                let mut state = State::open()?;
                let id = jobs::resolve(&state, &job)?;
                let (view, created) = jobs::retry(&mut state, id, acknowledge_unknown)?;
                started(&view, created, json_mode, no_driver, min_level)
            }
            Command::Hosts { action: None } => {
                let state = State::open()?;
                let view = overview(&state, 200)?;
                show(json_mode, &view.hosts, || host_lines(&view).join("\n"))?;
                Ok(0)
            }
            Command::Hosts {
                action: Some(HostsCmd::Probe),
            } => {
                State::open()?.probe_local()?;
                show(json_mode, &json!({"probed": "local"}), || {
                    "probed local".into()
                })?;
                Ok(0)
            }
            Command::Hosts {
                action:
                    Some(HostsCmd::Limit {
                        alias,
                        slots,
                        headroom_cpus,
                        headroom_memory,
                        max_probe_age,
                    }),
            } => {
                let mut state = State::open()?;
                let limits = jobs::tune(
                    &mut state,
                    &alias,
                    slots,
                    headroom_cpus.as_deref().map(jobs::parse_cpus).transpose()?,
                    headroom_memory
                        .as_deref()
                        .map(jobs::parse_size)
                        .transpose()?,
                    max_probe_age,
                )?;
                show(
                    json_mode,
                    &json!({"alias": alias, "slots": limits.slots}),
                    || format!("{alias}: {} slots", limits.slots),
                )?;
                Ok(0)
            }
            Command::Audit => {
                let state = State::open()?;
                let events = state.ledger.events()?;
                show(json_mode, &events, || {
                    events
                        .iter()
                        .map(|e| {
                            format!("{} {} {} {} {}", e.seq, e.tick, e.kind, e.subject, e.detail)
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })?;
                Ok(0)
            }
            Command::Report => {
                let state = State::open()?;
                let tally = state.journal.tally()?;
                show(json_mode, &tally, || {
                    let mut lines = vec![
                        format!("jobs: {}", tally.jobs),
                        format!("attempts: {}", tally.attempts),
                        format!("receipts: {}", tally.receipts),
                        format!("held: {}", tally.held),
                    ];
                    lines.extend(tally.by_class.iter().map(|(k, v)| format!("{k}: {v}")));
                    lines.join("\n")
                })?;
                Ok(0)
            }
            Command::Doctor => {
                let checks = doctor::run();
                show(json_mode, &checks, || {
                    checks
                        .iter()
                        .map(|c| format!("{:<4} {}: {}", c.level, c.name, c.detail))
                        .collect::<Vec<_>>()
                        .join("\n")
                })?;
                Ok(if checks.iter().any(|c| c.level == "fail") {
                    i32::from(DOCTOR)
                } else {
                    0
                })
            }
            Command::Route { action } => match action {
                RouteCmd::Install {
                    shim_dir,
                    commands,
                    shell_rc,
                    claude_settings,
                } => {
                    let said = route::install(&shim_dir, &commands, &shell_rc, &claude_settings)?;
                    show(json_mode, &said, || said.join("\n"))?;
                    Ok(0)
                }
                RouteCmd::Uninstall => {
                    let (said, warned) = route::uninstall()?;
                    for line in &warned {
                        eprintln!("rigyard: {line}");
                    }
                    show(json_mode, &said, || said.join("\n"))?;
                    Ok(0)
                }
                RouteCmd::Status => {
                    let value = route::status()?;
                    show(json_mode, &value, || {
                        serde_json::to_string_pretty(&value).unwrap_or_default()
                    })?;
                    Ok(0)
                }
                RouteCmd::Shim { name, args } => route::shim(&name, &args),
                RouteCmd::Hook => {
                    let mut input = String::new();
                    let _ = std::io::stdin().read_to_string(&mut input);
                    if let Some(output) = route::hook(&input) {
                        println!("{output}");
                    }
                    Ok(0)
                }
            },
            Command::Mcp { allow } => {
                mcp::serve(mcp::parse_allow(&allow)?)?;
                Ok(0)
            }
            Command::Tui { once, size, theme } => {
                let state = State::open()?;
                if !once {
                    tui::run(&state, theme)?;
                    return Ok(0);
                }
                let (width, height) = size
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse::<u16>().ok()?, h.parse::<u16>().ok()?)))
                    .filter(|(w, h)| *w >= 20 && *h >= 8)
                    .ok_or_else(|| {
                        Fail::new(USAGE, format!("{size:?} is not a size like 80x24"))
                    })?;
                let view = overview(&state, 200)?;
                print!("{}", tui::text(&tui::draw(&view, theme, width, height, 0)));
                Ok(0)
            }
        }
    })();
    match outcome {
        Ok(code) => code,
        Err(fail) => {
            eprintln!("rigyard: {}", fail.message);
            i32::from(fail.code)
        }
    }
}
