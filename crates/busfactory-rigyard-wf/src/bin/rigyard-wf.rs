#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_wf::admit::ledger_file;
use busfactory_rigyard_wf::cutover::{self, Run};
use busfactory_rigyard_wf::machine::{self, Machine};
use busfactory_rigyard_wf::owner::{self, Owner};
use busfactory_rigyard_wf::{holders, install, paths, switch};
use clap::{Args, Parser};

#[derive(Parser)]
#[command(
    name = "rigyard-wf",
    about = "Rigyard in front of Wave Factory's slot queue: install the patched build, switch projects on and off, look at the queue"
)]
enum Cli {
    #[command(
        about = "Build Wave Factory at the pinned commit with the admission patch and install it"
    )]
    Install {
        #[arg(long, help = "a clean checkout of Wave Factory at the pinned commit")]
        source: PathBuf,
        #[arg(
            long,
            help = "where the wave-factory binary lives; the old one is kept beside it"
        )]
        bin: PathBuf,
        #[arg(long, help = "where the build goes (default: next to the state)")]
        target_dir: Option<PathBuf>,
    },
    #[command(about = "Put the unpatched wave-factory back")]
    Uninstall,
    #[command(about = "Send the admission of a protected project through Rigyard")]
    Enable(Which),
    #[command(about = "Send it back to Wave Factory's own queue, with the files as they were")]
    Disable(Which),
    #[command(
        about = "Hand admission on this computer to Wave Factory or to Rigyard: drain, switch, fence; or undo a cutover that did not finish"
    )]
    Cutover(Handover),
    #[command(about = "The limits Rigyard works by, what is installed, who holds and who waits")]
    Status,
    #[command(
        about = "Hold a test device as `wave-factory device hold` does, after Rigyard has reserved it exclusively"
    )]
    DeviceHold {
        #[arg(long, help = "the main checkout of the project")]
        project: PathBuf,
        #[arg(long)]
        who: String,
        #[arg(long)]
        minutes: f64,
        device: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Args)]
struct Handover {
    #[arg(
        long,
        value_enum,
        conflicts_with_all = ["rollback", "recover"],
        help = "who owns admission afterwards"
    )]
    to: Option<Owner>,
    #[arg(
        long,
        conflicts_with = "recover",
        help = "put back the previous owner and the files as they were, from wherever a cutover stopped"
    )]
    rollback: bool,
    #[arg(
        long,
        help = "finish a cutover that already switched, or roll back one that did not"
    )]
    recover: bool,
    #[arg(
        long,
        default_value_t = 300,
        help = "seconds that work already admitted may take to finish before the cutover gives up and rolls back"
    )]
    drain_wait: u64,
}

#[derive(Args)]
struct Which {
    #[arg(
        long,
        conflicts_with = "all",
        help = "the main checkout of one protected project"
    )]
    project: Option<PathBuf>,
    #[arg(
        long,
        help = "every project on the list in machine.toml (enable) or every one that is on (disable)"
    )]
    all: bool,
}

fn main() {
    let cli = Cli::parse();
    let state = busfactory_rigyard_admission::host::state_home();
    if let Some(why) = install::earlier_state(&state) {
        eprintln!("rigyard-wf: {why}");
        std::process::exit(1);
    }
    let machine_toml = paths::machine_toml();
    let result = match cli {
        Cli::Install {
            source,
            bin,
            target_dir,
        } => {
            let target = target_dir.unwrap_or_else(|| state.join("build"));
            install::install(&source, &bin, &target, &state).map(|record| {
                format!(
                    "installed the patched wave-factory ({}) at {}; the old one is kept at {}",
                    &record.patched_sha[..12],
                    record.bin.display(),
                    record
                        .unpatched
                        .map_or("nowhere, there was none".to_string(), |p| p
                            .display()
                            .to_string())
                )
            })
        }
        Cli::Uninstall => install::uninstall(&state),
        Cli::Enable(which) => enable(&state, &machine_toml, &which),
        Cli::Disable(which) => disable(&state, &machine_toml, &which),
        Cli::Cutover(handover) => {
            let mut run = Run::new(
                &state,
                &machine_toml,
                std::time::Duration::from_secs(handover.drain_wait),
                std::env::var("RIGYARD_WF_KILL_AT")
                    .ok()
                    .and_then(|text| text.parse().ok()),
            );
            match (handover.to, handover.rollback, handover.recover) {
                (Some(Owner::Rigyard), false, false) => install::admit_program(&state)
                    .and_then(|admit| cutover::cutover(&mut run, Owner::Rigyard, &admit)),
                (Some(Owner::Native), false, false) => {
                    cutover::cutover(&mut run, Owner::Native, Path::new(""))
                }
                (None, true, false) => cutover::rollback(&mut run),
                (None, false, true) => cutover::recover(&mut run),
                _ => Err("give --to native, --to rigyard, --rollback or --recover".into()),
            }
        }
        Cli::Status => status(&state, &machine_toml),
        Cli::DeviceHold {
            project,
            who,
            minutes,
            device,
            command,
        } => (|| -> Result<String, String> {
            let admit = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .with_file_name("rigyard-wf-admit");
            let mut reserving = Command::new(&admit)
                .env("WAVE_FACTORY_PROJECT", &project)
                .env("WAVE_FACTORY_AGENT", &who)
                .env("WAVE_FACTORY_ADMIT_KIND", "device")
                .env("WAVE_FACTORY_ADMIT_WHAT", format!("device {device}"))
                .env("WAVE_FACTORY_ADMIT_DEVICES", &device)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|e| format!("cannot start {}: {e}", admit.display()))?;
            let lease = reserving.stdin.take();
            let answers = BufReader::new(
                reserving
                    .stdout
                    .take()
                    .ok_or("the reservation has no output")?,
            );
            let mut granted = false;
            for line in answers.lines() {
                let line = line.map_err(|e| e.to_string())?;
                if let Some(note) = line.strip_prefix("note ") {
                    eprintln!("{note}");
                } else if line == "granted" {
                    granted = true;
                    break;
                }
            }
            if !granted {
                return Err("the reservation ended without a grant".into());
            }
            let held = Command::new("wave-factory")
                .current_dir(&project)
                .args([
                    "device",
                    "hold",
                    device.as_str(),
                    "--who",
                    who.as_str(),
                    "--minutes",
                ])
                .arg(minutes.to_string())
                .arg("--")
                .args(&command)
                .status();
            drop(lease);
            let _ = reserving.wait();
            let held = held.map_err(|e| format!("cannot start wave-factory: {e}"))?;
            std::process::exit(held.code().unwrap_or(1))
        })(),
    };
    match result {
        Ok(text) => println!("{text}"),
        Err(why) => {
            eprintln!("rigyard-wf: {why}");
            std::process::exit(1);
        }
    }
}

fn enable(state: &Path, machine_toml: &Path, which: &Which) -> Result<String, String> {
    let admit = install::admit_program(state)?;
    let roots: Vec<PathBuf> = match (&which.project, which.all) {
        (Some(project), false) => vec![project.clone()],
        (None, true) => Machine::load(machine_toml, machine::total_memory())?
            .projects
            .into_iter()
            .map(|p| p.path)
            .collect(),
        _ => return Err("give --project <folder> or --all".into()),
    };
    let mut done: Vec<PathBuf> = Vec::new();
    for root in &roots {
        if let Err(why) = switch::enable(state, machine_toml, root, &admit) {
            for back in &done {
                let _ = switch::disable(state, machine_toml, back);
            }
            return Err(why);
        }
        done.push(root.clone());
    }
    let shown: Vec<String> = done.iter().map(|p| p.display().to_string()).collect();
    Ok(format!(
        "switched on for {}. Sessions started from now on use it; a session that is running keeps its old environment",
        shown.join(", ")
    ))
}

fn disable(state: &Path, machine_toml: &Path, which: &Which) -> Result<String, String> {
    let roots: Vec<PathBuf> = match (&which.project, which.all) {
        (Some(project), false) => vec![project.clone()],
        (None, true) => switch::enabled(state).into_iter().map(|e| e.root).collect(),
        _ => return Err("give --project <folder> or --all".into()),
    };
    let (mut lines, mut failed) = (Vec::new(), Vec::new());
    for root in &roots {
        match switch::disable(state, machine_toml, root) {
            Ok(report) => {
                lines.push(format!("switched off for {}", root.display()));
                lines.extend(report.into_iter().map(|line| format!("  {line}")));
            }
            Err(why) => failed.push(why),
        }
    }
    if failed.is_empty() {
        Ok(lines.join("\n"))
    } else {
        Err(format!("{}\n{}", failed.join("\n"), lines.join("\n")))
    }
}

fn status(state: &Path, machine_toml: &Path) -> Result<String, String> {
    let total = machine::total_memory();
    let (machine, wrong) = Machine::in_force(machine_toml, total);
    let effective = machine.effective(machine::cores(), total);
    let mut lines = Vec::new();
    if let Some(why) = wrong {
        lines.push(format!(
            "machine.toml is wrong, so the defaults hold: {why}"
        ));
    }
    lines.push(match owner::read(state) {
        Ok(None) => "owner: none recorded (no cutover has run: a project that is switched on goes through Rigyard, the others stay native)".to_string(),
        Ok(Some(custody)) => format!(
            "owner: {} (generation {}{})",
            custody.owner,
            custody.generation,
            if custody.draining { ", draining" } else { "" }
        ),
        Err(why) => format!("owner: lost, {why}"),
    });
    if let Some(note) = cutover::describe(state) {
        lines.push(format!("cutover: {note}"));
    }
    lines.push(format!(
        "limit: {}",
        effective
            .limit
            .map_or("unknown".to_string(), machine::shown)
    ));
    lines.push(format!("slots: {}", effective.slots));
    lines.push(format!("reserve: {}", machine::shown(effective.reserve)));
    lines.push(match install::record(state) {
        Some(record) => format!(
            "installed: the patched wave-factory {} at {}{}",
            &record.patched_sha[..12],
            record.bin.display(),
            if record.feed_patch_sha.is_empty() {
                ", built without the viewer feed patch: run uninstall and install to get it"
            } else {
                ""
            }
        ),
        None => "installed: no".to_string(),
    });
    let on: Vec<String> = switch::enabled(state)
        .iter()
        .map(|e| e.root.display().to_string())
        .collect();
    lines.push(format!(
        "switched on: {}",
        if on.is_empty() {
            "none".to_string()
        } else {
            on.join(", ")
        }
    ));
    let file = ledger_file(state);
    if file.exists() {
        let ledger = Ledger::open(&file).map_err(|e| e.to_string())?;
        for holder in holders::list(state) {
            let tick = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            let word = match ledger.status(holder.job, holder.attempt, tick) {
                Ok(Status::Admitted(_)) => "holding".to_string(),
                Ok(Status::Queued(reason)) => format!("waiting ({reason})"),
                _ => "unknown".to_string(),
            };
            lines.push(format!(
                "{word}: {} for {} (agent {:?}, process {})",
                holder.what, holder.project, holder.agent, holder.pid
            ));
        }
    }
    Ok(lines.join("\n"))
}
