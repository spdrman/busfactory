//! The command line of `busfactory depot` (spec section 5.1). Every action and flag parses; an
//! action without a body says so and exits [`exit::NOT_BUILT`].
//!
//! `busfactory` hands over everything after `depot` before its own parser runs, so depot's words
//! never collide with the prompt argument.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{DepotError, ErrorCode};
use busfactory_depot_core::{JobId, JobState, Priority};
use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "busfactory depot",
    bin_name = "busfactory depot",
    about = "Queue builds and tests on a local pool of workers; without an action, open the depot screen"
)]
pub struct DepotCli {
    /// depot config file (default: $DEPOT_CONFIG, else <config home>/depot/config.toml)
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        help = "A pool named in the config's [coordinators.<name>] tables instead of [client]"
    )]
    pub coordinator: Option<String>,
    /// Machine output on stdout, diagnostics on stderr
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub action: Option<Action>,
}

#[derive(Subcommand, Debug)]
pub enum Action {
    /// Run the coordinator
    Serve,
    /// Submit, follow the output and exit with the command's status
    Run {
        #[command(flatten)]
        job: JobArgs,
        /// Ctrl-C cancels the job instead of detaching from it
        #[arg(long)]
        cancel_on_interrupt: bool,
    },
    /// Submit and print the job id
    Submit(JobArgs),
    /// Jobs, newest first
    List {
        #[arg(long, value_name = "STATE")]
        state: Option<JobState>,
        #[arg(long, value_name = "NAME")]
        project: Option<String>,
        #[arg(long, value_name = "NAME")]
        agent: Option<String>,
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
        /// The cursor the previous page printed
        #[arg(long, value_name = "ID")]
        cursor: Option<JobId>,
    },
    #[command(
        about = "One job, or with no job id the pool: queue, waits, workers and what binds first"
    )]
    Status { job: Option<JobId> },
    /// Wait until a job settles; giving up never cancels it
    Wait {
        #[arg(required = true, value_name = "JOB")]
        jobs: Vec<JobId>,
        #[arg(
            long,
            conflicts_with = "all",
            help = "Return when the first of the jobs settles"
        )]
        any: bool,
        #[arg(
            long,
            help = "Return when every job has settled (the default with several jobs)"
        )]
        all: bool,
        /// e.g. 45s, 30m, 2h
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
    },
    /// A job's output
    Logs {
        job: JobId,
        /// Keep printing until the job is over
        #[arg(long)]
        follow: bool,
        /// Start after this log cursor
        #[arg(long, value_name = "N", default_value_t = 0)]
        cursor: u64,
    },
    /// A job's saved files
    #[command(subcommand)]
    Artifacts(ArtifactsAction),
    /// Ask for a job to stop
    Cancel {
        job: JobId,
        #[arg(long)]
        force: bool,
    },
    /// A new attempt of a finished job
    Retry {
        job: JobId,
        /// Accept that the previous attempt, outcome unknown, may already have had effects
        #[arg(long)]
        acknowledge_unknown: bool,
    },
    /// Workers, their capacity and their reservations
    Workers,
    #[command(about = "Make the running coordinator re-read its config file (run on the manager; --config is a path inside the container, default /depot/config.toml)")]
    Reload,
    #[command(about = "Restart the coordinator and record why (run on the manager, with an operator token in the client config)")]
    Restart {
        #[arg(long, value_name = "WHY")]
        reason: String,
    },
    #[command(about = "A node of the pool", subcommand)]
    Node(NodeAction),
    #[command(about = "The saved build caches per cache key", subcommand)]
    Cache(CacheAction),
    #[command(about = "The coordinator's state directory", subcommand)]
    State(StateAction),
    #[command(about = "A node's guard service", subcommand)]
    Guard(GuardAction),
    #[command(about = "What the coordinator and the nodes did, from the journal: starts, stops, label changes, node removals")]
    Audit {
        #[arg(long, value_name = "DURATION", default_value = "1h", help = "How far back: 90s, 30m, 24h")]
        since: String,
    },
    #[command(about = "How deep the queue is, the oldest wait per profile and why the head waits")]
    Queue,
    #[command(about = "One document for the periodic audit: reserved against measured per node, slow passes, leftovers, pending removals, waits against run times, jobs per arch, and what looks wrong (use --json)")]
    Report,
    /// Change the config file
    #[command(subcommand)]
    Config(ConfigAction),
    /// Pick the host that takes the lab from the host inventory and what is free on each
    LabHost {
        /// The host inventory (TOML)
        #[arg(long, value_name = "PATH")]
        inventory: PathBuf,
        /// Allow privileged containers on a host whose inventory entry does not agree to it
        #[arg(long)]
        privileged_ok: bool,
        /// Print shell assignments for tools/depot-lab/up.sh
        #[arg(long)]
        env: bool,
    },
    /// Check that a backup restores: open a copy of it in a scratch directory and count the jobs
    BackupDrill {
        backup: PathBuf,
        /// Where to open the copy (default: a temporary directory)
        #[arg(long, value_name = "DIR")]
        scratch: Option<PathBuf>,
    },
    /// Put a backup into a state directory; the files already there are kept as .superseded
    BackupRestore { backup: PathBuf, state_dir: PathBuf },
    /// When the last backup and the last passing drill were, and what is overdue
    BackupStatus,
    /// Move the coordinator to another host from the newest backup
    Failover {
        #[arg(long, value_name = "HOST")]
        target_host: String,
        /// The host to stop the coordinator on first
        #[arg(long, value_name = "HOST")]
        old_host: Option<String>,
        #[arg(long, value_name = "UNIT", default_value = "depot-coordinator")]
        unit: String,
        /// The target's state directory
        #[arg(long, value_name = "DIR")]
        state_dir: String,
        /// Where the backup is copied to on the target
        #[arg(long, value_name = "DIR")]
        restore_dir: String,
        /// The address clients and workers use from now on
        #[arg(long, value_name = "URL")]
        new_url: String,
        /// A file to write the new address to
        #[arg(long, value_name = "FILE")]
        pointer_file: Option<String>,
        /// Print the steps without running them
        #[arg(long)]
        dry_run: bool,
    },
    /// What the recorded durations say about the timeouts and the report wait
    Tune {
        /// Per job class: reserved memory against the anonymous peak, CPU, and a suggested reserve_memory
        #[arg(long)]
        reservations: bool,
        /// How many days of finished jobs to read (with --reservations)
        #[arg(long, value_name = "DAYS", requires = "reservations", default_value_t = busfactory_depot_core::reservations::DEFAULT_DAYS)]
        days: u32,
    },
    /// Time each candidate volume for the coordinator's journal and say which one to use
    DiskProbe {
        /// A volume to time (repeatable; default the disks mounted here)
        #[arg(long = "volume", value_name = "PATH")]
        volumes: Vec<PathBuf>,
        /// Image with python3 for the throw-away probe container
        #[arg(long, value_name = "IMAGE")]
        image: Option<String>,
        /// Write and fsync rounds per volume
        #[arg(long, value_name = "N", default_value_t = 300)]
        rounds: usize,
        /// The docker command to use, e.g. "ssh nas docker"
        #[arg(long, value_name = "COMMAND")]
        docker: Option<String>,
        /// The iSCSI target config (JSON) whose backing files count as users of a volume
        #[arg(long, value_name = "PATH")]
        iscsi_config: Option<PathBuf>,
    },
    #[command(about = "Report this node's pressure and load to the coordinator, for the guard service to run")]
    Probe {
        #[arg(long, value_name = "ID", help = "The Swarm node id this runs on")]
        node: String,
        #[arg(long, value_name = "SECONDS", default_value_t = 10, help = "Seconds between reports")]
        interval: u64,
        #[arg(long, help = "Report once and exit")]
        once: bool,
        #[arg(long, value_name = "IMAGE", help = "An image on this node with nvidia-smi: also ask it which cards the node still sees. Use the image of the gpu-amd64 alias, so the probe and the jobs run the same one")]
        gpu_image: Option<String>,
        #[arg(long, value_name = "N", default_value_t = 1, help = "How many cards the node should list")]
        gpu_expect: u32,
    },
}

#[derive(Subcommand, Debug)]
pub enum StateAction {
    #[command(about = "Copy the journal and its files to another directory, check the counts, point the config at it and keep the old one as .superseded (stop the coordinator first)")]
    Move {
        #[arg(long, value_name = "DIR")]
        to: PathBuf,
        #[arg(long, value_name = "DIR", help = "Put snapshots, artifacts, staging and job output here, apart from the journal")]
        blobs: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum GuardAction {
    #[command(about = "Update a node's guard service in place to the guard image (run on the manager; needs no coordinator restart)")]
    Update {
        node: String,
        #[arg(long, value_name = "IMAGE", help = "Default: guard_images for the node's architecture in setup.toml next to the config, else guard_image")]
        image: Option<String>,
        #[arg(long, value_name = "IMAGE", help = "Also run the card probe from this guard: an image on the node with nvidia-smi (gives the guard the engine socket and root)")]
        gpu_image: Option<String>,
        #[arg(long, value_name = "N", default_value_t = 1, help = "With --gpu-image, how many cards the node should list")]
        gpu_expect: u32,
    },
}

#[derive(Subcommand, Debug)]
pub enum CacheAction {
    #[command(about = "Every cache key you can see: pull request, state, generation, nodes and sizes")]
    List,
    #[command(about = "One cache key in detail")]
    Status { key: String },
    #[command(about = "Remove a key's volumes on every node, by key or by pull request (refused while a job holds the key)")]
    Drop {
        key: Option<String>,
        #[arg(long, value_name = "N", help = "The pull request number instead of the key")]
        pr: Option<u64>,
        #[arg(long, value_name = "OWNER/NAME", help = "With --pr, when several repositories use the pool")]
        repo: Option<String>,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the audit; merged or closed destroys the key at once, cancelling its jobs"
        )]
        reason: String,
        #[arg(long, value_name = "NODE", help = "Forget the cache copies a node held without asking it (operators; for a node gone for good)")]
        forget_node: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum NodeAction {
    #[command(about = "Take a node out of the pool on purpose: drop its label and its name in pool.expected_workers")]
    Remove {
        name: String,
        #[arg(long, value_name = "TEXT", default_value = "by hand", help = "Why, kept in the roster and the audit")]
        why: String,
    },
    #[command(about = "Put a node in the pool: roster entry in, label on")]
    Add {
        name: String,
        #[arg(long, value_name = "TEXT", default_value = "by hand", help = "Why, kept in the roster and the audit")]
        why: String,
    },
    #[command(about = "Keep a node in the roster but out of placement until node add: label off")]
    Maintain {
        name: String,
        #[arg(long, value_name = "TEXT", default_value = "by hand", help = "Why, kept in the roster and the audit")]
        why: String,
    },
    #[command(about = "Set a node's role in the roster: control keeps jobs off it, worker lets it take them")]
    Role {
        name: String,
        #[arg(value_parser = parse_role, help = "control or worker")]
        role: busfactory_depot_core::config::Role,
        #[arg(long, value_name = "TEXT", default_value = "by hand", help = "Why, kept in the roster and the audit")]
        why: String,
        #[arg(
            long = "for",
            value_name = "DURATION",
            value_parser = parse_lease,
            help = "Hold the role for this long (90, 45s, 30m, 2h; at most 24h), then put back the one the node had; run it again to renew"
        )]
        lease: Option<String>,
    },
}

fn parse_lease(text: &str) -> Result<String, String> {
    busfactory_depot_core::config::parse_duration_seconds(text).map(|_| text.to_owned()).map_err(|e| e.message)
}

fn parse_role(text: &str) -> Result<busfactory_depot_core::config::Role, String> {
    use busfactory_depot_core::config::Role;
    match text {
        "control" => Ok(Role::Control),
        "worker" => Ok(Role::Worker),
        other => Err(format!("{other:?} is not a role: control or worker")),
    }
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Write one client setting: client.url, client.token_file or client.ca_file
    Set { key: String, value: String },
}

#[derive(Subcommand, Debug)]
pub enum ArtifactsAction {
    /// Names, sizes and digests
    List { job: JobId },
    /// Download into a directory, checking each digest
    Fetch {
        job: JobId,
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Only this artifact id (repeatable; default all)
        #[arg(long = "artifact", value_name = "ID")]
        artifacts: Vec<String>,
    },
}

/// What `run` and `submit` share.
#[derive(Args, Debug, Default)]
pub struct JobArgs {
    /// Resource profile: lint, unit-test, build, integration, e2e, release-build or your own
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// CPUs to reserve and limit to, e.g. 2.5
    #[arg(long, value_name = "N")]
    pub cpu: Option<String>,
    /// Memory to reserve and limit to, e.g. 4GiB
    #[arg(long, value_name = "SIZE")]
    pub memory: Option<String>,
    #[arg(
        long,
        value_name = "SIZE",
        help = "Disk to reserve on the node, e.g. 10GiB; counted against the node's [nodes.<name>] disk budget"
    )]
    pub disk: Option<String>,
    /// An approved image alias
    #[arg(long, value_name = "ALIAS")]
    pub image: Option<String>,
    #[arg(
        long,
        value_name = "ARCH",
        help = "amd64, arm64 or any (default: what the image alias is built for)"
    )]
    pub platform: Option<PlatformChoice>,
    /// The worktree to snapshot (default: the one around the current directory)
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    #[arg(
        long = "extra-workspace",
        value_name = "NAME=DIR",
        help = "Another worktree to send; the variable NAME holds the path the job sees it at (repeatable)"
    )]
    pub extra_workspaces: Vec<String>,
    /// Working directory, relative to the workspace
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<String>,
    /// How long the command may run, e.g. 30m
    #[arg(long, value_name = "DURATION")]
    pub timeout: Option<String>,
    /// How long the job may wait to start
    #[arg(long, value_name = "DURATION")]
    pub queue_timeout: Option<String>,
    #[arg(
        long,
        value_name = "LEVEL",
        default_value = "normal",
        help = "low, normal or high: the queue is in priority order, then in submission order"
    )]
    pub priority: Priority,
    /// GPUs to reserve, e.g. 1
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub gpus: u32,
    /// Run again by itself this many times when the pool, not the command, ended the job
    #[arg(long, value_name = "N")]
    pub retries: Option<u32>,
    /// Also retry after this ending (only timed_out)
    #[arg(long = "retry-on", value_name = "ENDING", value_parser = ["timed_out"])]
    pub retry_on: Option<String>,
    /// A label the worker must carry (repeatable)
    #[arg(long = "require", value_name = "LABEL")]
    pub requires: Vec<String>,
    /// Save files matching this glob (repeatable)
    #[arg(long = "artifact", value_name = "GLOB")]
    pub artifacts: Vec<String>,
    /// Like --artifact, and the job fails when nothing matches (repeatable)
    #[arg(long = "require-artifact", value_name = "GLOB")]
    pub required_artifacts: Vec<String>,
    /// Set a variable for the command (repeatable)
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Submitting again with the same key returns the same job
    #[arg(long, value_name = "KEY")]
    pub idempotency_key: Option<String>,
    #[arg(
        long,
        value_name = "KEY",
        help = "Keep the build cache of jobs with this key together (lower case letters, digits, . _ -)"
    )]
    pub cache_key: Option<String>,
    #[arg(
        long,
        value_name = "N",
        requires = "repo",
        help = "Pull request number: keeps the cache under a key made from --repo and N, and records both for the merge"
    )]
    pub pr: Option<u64>,
    #[arg(long, value_name = "OWNER/NAME", help = "Repository of --pr; needed with it, so one number in two repositories never shares a cache")]
    pub repo: Option<String>,
    #[arg(long, help = "Throw the saved build cache of the key away before this job starts")]
    pub cache_reset: bool,
    #[arg(
        long,
        value_name = "NAME",
        help = "Name the kind of job (lower case letters, digits, . _ -), so jobs of one kind share what the queue learns about their memory"
    )]
    pub class: Option<String>,
    #[arg(long, value_name = "NAME")]
    pub project: Option<String>,
    #[arg(long, value_name = "NAME")]
    pub agent: Option<String>,
    #[arg(
        long,
        value_name = "MODE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "required",
        help = "Tell the open busfactory session about the job; with no session nothing is submitted, unless =optional"
    )]
    pub register: Option<RegisterMode>,
    #[arg(
        long,
        value_name = "ID",
        requires = "register",
        help = "The session --register tells (default: the only live one of this user)"
    )]
    pub session: Option<String>,
    /// The command, after `--`; it runs without a shell
    #[arg(last = true, required = true, value_name = "COMMAND")]
    pub argv: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum PlatformChoice {
    Amd64,
    Arm64,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum RegisterMode {
    Required,
    Optional,
}

/// Parses what follows `depot`. Help and usage errors print and exit here (0 or 2), as clap does
/// for the rest of the command.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> DepotCli {
    DepotCli::parse_from(std::iter::once(OsString::from("busfactory depot")).chain(args))
}

fn invalid_write(path: &Path, e: std::io::Error) -> DepotError {
    DepotError::new(
        ErrorCode::InvalidConfig,
        format!("cannot write {}: {e}", path.display()),
    )
}

pub(crate) fn set_client_setting(
    config: Option<&Path>,
    key: &str,
    value: &str,
) -> Result<PathBuf, DepotError> {
    let path = busfactory_depot_core::config::discover(config)
        .or_else(|| {
            let home = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
            Some(home.join("depot").join("config.toml"))
        })
        .unwrap_or_else(|| PathBuf::from("config.toml"));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let written = DepotConfig::with_client_setting(&text, key, value)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| invalid_write(&path, e))?;
    }
    std::fs::write(&path, written).map_err(|e| invalid_write(&path, e))?;
    Ok(path)
}

/// Says that `what` has no body in this build.
pub fn not_built(what: &str) -> u8 {
    eprintln!("depot: {what} is not built yet");
    exit::NOT_BUILT
}

/// Runs one action. The screen (no action) is opened by the `busfactory` binary, which has the TUI.
pub fn run(cli: DepotCli) -> u8 {
    match cli.action {
        None => not_built("the depot screen"),
        Some(Action::Serve) => match crate::serve::serve(cli.config.as_deref()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("depot: {e}");
                exit::VALIDATION
            }
        },
        Some(Action::Config(ConfigAction::Set { key, value })) => {
            match set_client_setting(cli.config.as_deref(), &key, &value) {
                Ok(path) => {
                    println!("{key} is set in {}", path.display());
                    0
                }
                Err(e) => {
                    eprintln!("depot: {}", e.message);
                    exit::VALIDATION
                }
            }
        }
        Some(
            action @ (Action::BackupDrill { .. }
            | Action::BackupRestore { .. }
            | Action::BackupStatus
            | Action::Failover { .. }),
        ) => crate::backup_cli::run(action, cli.config.as_deref(), cli.json),
        Some(Action::State(StateAction::Move { to, blobs })) => {
            crate::state_move::run(cli.config.as_deref(), &to, blobs.as_deref(), cli.json)
        }
        Some(Action::Reload) => crate::restart::reload(cli.config.as_deref()),
        Some(Action::Tune { reservations: false, .. }) => crate::tuning::run(cli.config.as_deref(), cli.json),
        Some(Action::LabHost {
            inventory,
            privileged_ok,
            env,
        }) => crate::lab_hosts::run(&inventory, privileged_ok, env, cli.json),
        Some(Action::DiskProbe {
            volumes,
            image,
            rounds,
            docker,
            iscsi_config,
        }) => crate::disk_probe::run(
            cli.config.as_deref(),
            cli.json,
            volumes,
            image,
            rounds,
            docker,
            iscsi_config,
        ),
        Some(action) => crate::commands::run(
            action,
            cli.config.as_deref(),
            cli.coordinator.as_deref(),
            cli.json,
        ),
    }
}

/// `busfactory doctor --depot`.
pub fn doctor(config: Option<&Path>, coordinator: Option<&str>, json: bool, fix: Option<&str>) -> u8 {
    crate::doctor::run(config, coordinator, json, fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_move_runs_through_the_cli_and_leaves_the_old_directory_aside_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        std::fs::create_dir_all(&old).unwrap();
        crate::store::open(&old.join("journal.sqlite"), "lab").unwrap();
        let config = root.path().join("config.toml");
        std::fs::write(&config, format!("[server]\nstate_dir = {old:?}\n")).unwrap();
        let to = root.path().join("fast");
        let code = run(parse([
            "--config".into(),
            config.clone().into_os_string(),
            "state".into(),
            "move".into(),
            "--to".into(),
            to.clone().into_os_string(),
        ]));
        assert_eq!(code, 0);
        assert!(to.join("journal.sqlite").is_file());
        assert!(root.path().join("state.superseded").is_dir());
        let loaded = DepotConfig::load(Some(&config)).unwrap();
        assert_eq!(loaded.server.state_dir, to);
    }
}
