#![forbid(unsafe_code)]

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("rigyard-launch: Linux only");
    std::process::exit(70);
}

#[cfg(target_os = "linux")]
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use busfactory_rigyard_launch::spec::{LaunchSpec, Level};
#[cfg(target_os = "linux")]
use clap::{Args, Parser};
#[cfg(target_os = "linux")]
use uuid::Uuid;

#[cfg(target_os = "linux")]
#[derive(Parser)]
#[command(
    name = "rigyard-launch",
    about = "Run an admitted command and everything it starts inside one allocation"
)]
enum Cli {
    Run(Run),
    #[command(hide = true)]
    Supervise {
        #[arg(long)]
        report: PathBuf,
        #[arg(long)]
        spec: String,
    },
    #[command(hide = true)]
    Enter {
        #[arg(long)]
        parent: i32,
        #[arg(long)]
        procs: Option<PathBuf>,
        #[arg(long)]
        jobserver: Option<PathBuf>,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[cfg(target_os = "linux")]
#[derive(Args)]
struct Run {
    #[arg(long)]
    job: Uuid,
    #[arg(long, default_value_t = 1)]
    attempt: u32,
    #[arg(long)]
    reservation: String,
    #[arg(long)]
    cpus_nano: u64,
    #[arg(long)]
    memory_bytes: u64,
    #[arg(long)]
    pids_max: Option<u32>,
    #[arg(long, value_enum, default_value = "reduced")]
    min_level: Level,
    #[arg(long)]
    ledger: Option<PathBuf>,
    #[arg(long, default_value_t = 0)]
    now: u64,
    #[arg(long, default_value_os_t = std::env::temp_dir())]
    workdir: PathBuf,
    #[arg(long)]
    report: PathBuf,
    #[arg(long, default_value = "/sys/fs/cgroup")]
    cgroup_mount: PathBuf,
    #[arg(long, default_value = "/proc")]
    proc_dir: PathBuf,
    #[arg(long, default_value_t = 200)]
    grace_samples: u32,
    #[arg(long)]
    cwd: Option<PathBuf>,
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

#[cfg(target_os = "linux")]
fn main() {
    let code = match Cli::parse() {
        Cli::Run(run) => {
            let spec = LaunchSpec {
                job_id: run.job,
                attempt: run.attempt,
                reservation_id: run.reservation,
                nano_cpus: run.cpus_nano,
                memory_bytes: run.memory_bytes,
                pids_max: run.pids_max,
                min_level: run.min_level,
                command: run.command,
                cwd: run.cwd,
                ledger: run.ledger,
                now: run.now,
                workdir: run.workdir,
                cgroup_mount: run.cgroup_mount,
                proc_dir: run.proc_dir,
                grace_samples: run.grace_samples,
            };
            busfactory_rigyard_launch::client::run(&spec, &run.report)
        }
        Cli::Supervise { report, spec } => match serde_json::from_str(&spec) {
            Ok(spec) => busfactory_rigyard_launch::supervise::supervise(&spec, &report),
            Err(e) => {
                eprintln!("rigyard-launch: bad spec: {e}");
                70
            }
        },
        Cli::Enter {
            parent,
            procs,
            jobserver,
            command,
        } => busfactory_rigyard_launch::supervise::enter(
            procs.as_deref(),
            jobserver.as_deref(),
            parent,
            &command,
        ),
    };
    std::process::exit(code);
}
