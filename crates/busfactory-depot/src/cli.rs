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
use busfactory_depot_core::{PassengerState, Priority, TicketId};
use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "busfactory depot",
    bin_name = "busfactory depot",
    about = "Queue builds and tests on a local fleet of buses; without an action, open the depot screen"
)]
pub struct DepotCli {
    /// depot config file (default: $DEPOT_CONFIG, else <config home>/depot/config.toml)
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        help = "A fleet named in the config's [coordinators.<name>] tables instead of [client]"
    )]
    pub coordinator: Option<String>,
    /// Machine output on stdout, diagnostics on stderr
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub action: Option<Action>,
}

#[derive(Subcommand, Debug)]
pub enum RegistryAction {
    #[command(
        about = "Delete the registry's images the config and the running services do not need, keeping the newest few per repo, then garbage collect (run on the manager)"
    )]
    Prune {
        #[arg(long, help = "Say what would go and how much it frees; change nothing")]
        dry_run: bool,
        #[arg(
            long,
            value_name = "N",
            help = "Newest manifests to keep per repo (default: cleanup.registry_keep_last)"
        )]
        keep_last: Option<u32>,
        #[arg(
            long,
            help = "Delete the manifests but leave the garbage collection (which stops the registry for a moment) for later"
        )]
        no_collect: bool,
        #[arg(long, value_name = "NAME", default_value = "depot-registry")]
        container: String,
        #[arg(
            long,
            value_name = "HOST:PORT",
            help = "Default: the registry the approved images name"
        )]
        registry: Option<String>,
        #[arg(
            long,
            value_name = "PATH",
            help = "The CA (PEM) the registry's certificate is checked against (default: client.ca_file)"
        )]
        ca: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum Action {
    /// Run the coordinator
    Serve,
    /// Submit, follow the output and exit with the command's status
    Run {
        #[command(flatten)]
        passenger: PassengerArgs,
        /// Ctrl-C cancels the passenger instead of detaching from it
        #[arg(long)]
        cancel_on_interrupt: bool,
    },
    /// Submit and print the passenger id
    Submit(PassengerArgs),
    /// Passengers, newest first
    Passengers {
        #[arg(long, value_name = "STATE")]
        state: Option<PassengerState>,
        #[arg(long, value_name = "NAME")]
        project: Option<String>,
        #[arg(long, value_name = "NAME")]
        driver: Option<String>,
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
        /// The cursor the previous page printed
        #[arg(long, value_name = "ID")]
        cursor: Option<TicketId>,
    },
    #[command(
        about = "One passenger, or with no passenger id the fleet: queue, waits, buses and what binds first"
    )]
    Status {
        passenger: Option<TicketId>,
        #[arg(
            long,
            value_name = "WINDOW",
            value_parser = ["1h", "6h", "24h"],
            conflicts_with = "passenger",
            help = "Print the fleet's series as a table (with --json, as the coordinator sent it)"
        )]
        series: Option<String>,
    },
    /// Wait until a passenger settles; giving up never cancels it
    Wait {
        #[arg(required = true, value_name = "PASSENGER")]
        passengers: Vec<TicketId>,
        #[arg(
            long,
            conflicts_with = "all",
            help = "Return when the first of the passengers settles"
        )]
        any: bool,
        #[arg(
            long,
            help = "Return when every passenger has settled (the default with several passengers)"
        )]
        all: bool,
        /// e.g. 45s, 30m, 2h
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
    },
    /// A passenger's output
    Logs {
        passenger: TicketId,
        /// Keep printing until the passenger is over
        #[arg(long)]
        follow: bool,
        /// Start after this log cursor
        #[arg(long, value_name = "N", default_value_t = 0)]
        cursor: u64,
    },
    /// A passenger's saved files
    #[command(subcommand)]
    Parcels(ParcelsAction),
    /// Ask for a passenger to stop
    Cancel {
        passenger: TicketId,
        #[arg(long)]
        force: bool,
    },
    /// A new trip of a finished passenger
    Retry {
        passenger: TicketId,
        /// Accept that the previous trip, outcome unknown, may already have had effects
        #[arg(long)]
        acknowledge_unknown: bool,
    },
    /// Buses, their capacity and their seat reservations
    Buses,
    #[command(
        about = "Make the running coordinator re-read its config file, through its API (needs an operator token, no Docker CLI)"
    )]
    Reload,
    #[command(
        about = "Restart the coordinator and record why (run on the manager, with an operator token in the client config)"
    )]
    Restart {
        #[arg(long, value_name = "WHY")]
        reason: String,
    },
    #[command(about = "A bus of the fleet", subcommand)]
    Bus(BusAction),
    #[command(
        about = "The maintenance yard: buses kept out of placement",
        subcommand
    )]
    Yard(YardAction),
    #[command(about = "The saved build caches per cache key", subcommand)]
    Cache(CacheAction),
    #[command(about = "The coordinator's state directory", subcommand)]
    State(StateAction),
    #[command(about = "A bus's guard service", subcommand)]
    Guard(GuardAction),
    #[command(
        about = "What the coordinator and the buses did, from the journal: starts, stops, label changes, bus removals"
    )]
    Audit {
        #[arg(
            long,
            value_name = "DURATION",
            default_value = "1h",
            help = "How far back: 90s, 30m, 24h"
        )]
        since: String,
        #[arg(
            long,
            value_name = "NAME",
            conflicts_with = "all",
            help = "Show only rows of this kind (repeat for several), job_launch and job_stop included"
        )]
        kind: Vec<String>,
        #[arg(long, help = "Show every row, job_launch and job_stop included")]
        all: bool,
    },
    #[command(about = "How deep the queue is, the oldest wait per profile and why the head waits")]
    Queue,
    #[command(
        about = "One document for the periodic audit: reserved against measured per bus, slow passes, leftovers, pending removals, waits against run times, passengers per arch, and what looks wrong (use --json)"
    )]
    Report,
    #[command(
        about = "How well passengers estimated their memory and cpu, per profile, class and submitter, and who asks for more than twice what they used"
    )]
    Estimates {
        #[arg(long, value_name = "DAYS", default_value_t = busfactory_depot_core::seat_reservations::DEFAULT_DAYS)]
        days: u32,
    },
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
    /// Check that a backup restores: open a copy of it in a scratch directory and count the passengers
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
    #[command(about = "The registry's images", subcommand)]
    Registry(RegistryAction),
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
        /// The address clients and buses use from now on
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
        /// Per passenger class: reserved memory against the anonymous peak, CPU, and a suggested reserve_memory
        #[arg(long)]
        seat_reservations: bool,
        /// How many days of finished passengers to read (with --seat-reservations)
        #[arg(long, value_name = "DAYS", requires = "seat_reservations", default_value_t = busfactory_depot_core::seat_reservations::DEFAULT_DAYS)]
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
    #[command(
        about = "Report this bus's pressure and load to the coordinator, for the guard service to run"
    )]
    Probe {
        #[arg(long, value_name = "ID", help = "The Swarm node id this runs on")]
        bus: String,
        #[arg(
            long,
            value_name = "SECONDS",
            default_value_t = 10,
            help = "Seconds between reports"
        )]
        interval: u64,
        #[arg(long, help = "Report once and exit")]
        once: bool,
        #[arg(
            long,
            value_name = "IMAGE",
            help = "An image on this bus with nvidia-smi: also ask it which cards the bus still sees. Use the image of the gpu-amd64 alias, so the probe and the passengers run the same one"
        )]
        gpu_image: Option<String>,
        #[arg(
            long,
            value_name = "N",
            default_value_t = 1,
            help = "How many cards the bus should list"
        )]
        gpu_expect: u32,
    },
}

#[derive(Subcommand, Debug)]
pub enum StateAction {
    #[command(
        about = "Copy the journal and its files to another directory, check the counts, point the config at it and keep the old one as .superseded (stop the coordinator first)"
    )]
    Move {
        #[arg(long, value_name = "DIR")]
        to: PathBuf,
        #[arg(
            long,
            value_name = "DIR",
            help = "Put luggage, parcels, staging and passenger output here, apart from the journal"
        )]
        blobs: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum GuardAction {
    #[command(
        about = "Update a bus's guard service in place to the guard image (run on the manager; needs no coordinator restart)"
    )]
    Update {
        bus: String,
        #[arg(
            long,
            value_name = "IMAGE",
            help = "Default: guard_images for the bus's architecture in setup.toml next to the config, else guard_image"
        )]
        image: Option<String>,
        #[arg(
            long,
            value_name = "IMAGE",
            help = "Also run the card probe from this guard: an image on the bus with nvidia-smi (gives the guard the engine socket and root)"
        )]
        gpu_image: Option<String>,
        #[arg(
            long,
            value_name = "N",
            default_value_t = 1,
            help = "With --gpu-image, how many cards the bus should list"
        )]
        gpu_expect: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum CacheSort {
    Size,
    Age,
}

#[derive(Subcommand, Debug)]
pub enum CacheAction {
    #[command(
        about = "Every cache key you can see: pull request, state, generation, buses and sizes"
    )]
    List {
        #[arg(
            long,
            value_enum,
            help = "Order the text listing by total size, biggest first, or by last use, longest unused first"
        )]
        sort: Option<CacheSort>,
    },
    #[command(about = "One cache key in detail")]
    Status { key: String },
    #[command(
        about = "Remove a key's volumes on every bus, by key or by pull request (refused while a passenger holds the key)"
    )]
    Drop {
        key: Option<String>,
        #[arg(
            long,
            value_name = "N",
            help = "The pull request number instead of the key"
        )]
        pr: Option<u64>,
        #[arg(
            long,
            value_name = "OWNER/NAME",
            help = "With --pr, when several repositories use the fleet"
        )]
        repo: Option<String>,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the audit; merged or closed destroys the key at once, cancelling its passengers"
        )]
        reason: String,
        #[arg(
            long,
            value_name = "BUS",
            help = "Forget the cache copies a bus held without asking it (operators; for a bus gone for good)"
        )]
        forget_bus: Option<String>,
        #[arg(
            long,
            value_name = "AGE",
            conflicts_with_all = ["key", "pr", "forget_bus"],
            help = "Every key unused for this long instead of one key; the age needs a unit: 45s, 30m, 2h or 7d (a bare number is refused). Keys a passenger holds are skipped"
        )]
        older_than: Option<String>,
        #[arg(
            long,
            value_name = "NAME",
            requires = "older_than",
            help = "With --older-than, only this principal's keys (operators; anyone else already sees only their own)"
        )]
        principal: Option<String>,
        #[arg(
            long,
            value_name = "ARCH",
            requires = "older_than",
            help = "With --older-than, only keys of this platform, such as amd64 or arm64"
        )]
        platform: Option<String>,
        #[arg(
            long,
            conflicts_with = "forget_bus",
            help = "Ask the coordinator what the drop would take, including the passengers it would cancel, and remove nothing"
        )]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum BusAction {
    #[command(
        name = "check-out",
        about = "Take a bus out of the fleet on purpose: drop its label and its name in fleet.expected_buses"
    )]
    CheckOut {
        name: String,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the roster and the audit"
        )]
        why: String,
    },
    #[command(
        name = "check-in",
        about = "Put a bus in the fleet: roster entry in, label on"
    )]
    CheckIn {
        name: String,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the roster and the audit"
        )]
        why: String,
    },
    #[command(
        about = "Set a bus's role in the roster: control keeps passengers off it, bus lets it take them"
    )]
    Role {
        name: String,
        #[arg(value_parser = parse_role, help = "control or bus")]
        role: busfactory_depot_core::config::Role,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the roster and the audit"
        )]
        why: String,
        #[arg(
            long = "for",
            value_name = "DURATION",
            value_parser = parse_lease,
            help = "Hold the role for this long (90, 45s, 30m, 2h; at most 24h), then put back the one the bus had; run it again to renew"
        )]
        lease: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum YardAction {
    #[command(
        about = "Drain a bus: no new passengers, the ones riding finish, then it waits in the yard with its label off until bus check-in",
        long_about = "Drain a bus. It takes no new passengers at once, the passengers already riding there finish, and when the last one has settled its label comes off and it waits in the roster until bus check-in. Draining is the default. With --now the label comes off immediately, which stops the passengers riding there."
    )]
    Maintain {
        name: String,
        #[arg(
            long,
            value_name = "TEXT",
            default_value = "by hand",
            help = "Why, kept in the roster and the audit"
        )]
        why: String,
        #[arg(
            long,
            help = "Take the label off at once and stop the passengers riding there (the default is to drain)"
        )]
        now: bool,
    },
}

fn parse_lease(text: &str) -> Result<String, String> {
    busfactory_depot_core::config::parse_duration_seconds(text)
        .map(|_| text.to_owned())
        .map_err(|e| e.message)
}

fn parse_role(text: &str) -> Result<busfactory_depot_core::config::Role, String> {
    use busfactory_depot_core::config::Role;
    match text {
        "control" => Ok(Role::Control),
        "bus" => Ok(Role::Bus),
        other => Err(format!("{other:?} is not a role: control or bus")),
    }
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Write one client setting: client.url, client.token_file or client.ca_file
    Set { key: String, value: String },
}

#[derive(Subcommand, Debug)]
pub enum ParcelsAction {
    /// Names, sizes and digests
    List { passenger: TicketId },
    /// Download into a directory, checking each digest
    Fetch {
        passenger: TicketId,
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Only this parcel id (repeatable; default all)
        #[arg(long = "parcel", value_name = "ID")]
        parcels: Vec<String>,
    },
}

/// What `run` and `submit` share.
#[derive(Args, Debug, Default)]
pub struct PassengerArgs {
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
        help = "Disk to reserve on the bus, e.g. 10GiB; counted against the bus's [buses.<name>] disk budget"
    )]
    pub disk: Option<String>,
    /// An approved image alias
    #[arg(long, value_name = "ALIAS")]
    pub image: Option<String>,
    #[arg(
        long,
        value_name = "ARCH",
        help = "amd64, arm64 or any (default: any, whichever bus is free; pass amd64 or arm64 when the build output is arch-specific)"
    )]
    pub platform: Option<PlatformChoice>,
    /// The worktree to pack (default: the one around the current directory)
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Pack every file under the workspace, whether or not git tracks it, with the secret patterns still applied
    #[arg(long)]
    pub no_git: bool,
    #[arg(
        long = "extra-workspace",
        value_name = "NAME=DIR",
        help = "Another worktree to send; the variable NAME holds the path the passenger sees it at (repeatable)"
    )]
    pub extra_workspaces: Vec<String>,
    /// Working directory, relative to the workspace
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<String>,
    /// How long the command may run, e.g. 30m
    #[arg(long, value_name = "DURATION")]
    pub timeout: Option<String>,
    /// How long the passenger may wait to start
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
    /// Run again by itself this many times when the fleet, not the command, ended the passenger
    #[arg(long, value_name = "N")]
    pub retries: Option<u32>,
    /// Also retry after this ending (only timed_out)
    #[arg(long = "retry-on", value_name = "ENDING", value_parser = ["timed_out"])]
    pub retry_on: Option<String>,
    /// A label the bus must carry (repeatable)
    #[arg(long = "require", value_name = "LABEL")]
    pub requires: Vec<String>,
    #[arg(
        long = "cpu-model",
        value_name = "TEXT",
        help = "Only a bus whose reported CPU model contains this text, ignoring case, spacing and (R)/(TM) marks, e.g. \"intel core\". A Mac bus reports only \"Apple\""
    )]
    pub cpu_model: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Only the bus with this name (its id or hostname, ignoring case); two buses sharing a hostname need the id"
    )]
    pub bus: Option<String>,
    /// Save files matching this glob (repeatable)
    #[arg(long = "parcel", value_name = "GLOB")]
    pub parcels: Vec<String>,
    /// Like --parcel, and the passenger fails when nothing matches (repeatable)
    #[arg(long = "require-parcel", value_name = "GLOB")]
    pub required_parcels: Vec<String>,
    /// Set a variable for the command (repeatable)
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Submitting again with the same key returns the same passenger
    #[arg(long, value_name = "KEY")]
    pub idempotency_key: Option<String>,
    #[arg(
        long,
        value_name = "KEY",
        help = "Keep the build cache of passengers with this key together (lower case letters, digits, . _ -)"
    )]
    pub cache_key: Option<String>,
    #[arg(
        long,
        value_name = "N",
        requires = "repo",
        help = "Pull request number: keeps the cache under a key made from --repo and N, and records both for the merge"
    )]
    pub pr: Option<u64>,
    #[arg(
        long,
        value_name = "OWNER/NAME",
        help = "Repository of --pr; needed with it, so one number in two repositories never shares a cache"
    )]
    pub repo: Option<String>,
    #[arg(
        long,
        help = "Throw the saved build cache of the key away before this passenger starts"
    )]
    pub cache_reset: bool,
    #[arg(
        long,
        value_name = "NAME",
        help = "Name the kind of passenger (lower case letters, digits, . _ -), so passengers of one kind share what the queue learns about their memory"
    )]
    pub class: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Name who asks (lower case letters, digits, . _ -), so the estimates report can say who asks for more than the passenger used"
    )]
    pub submitter: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Send the passenger to a named queue of the fleet (lower case letters, digits, . _ -); without it the coordinator picks one"
    )]
    pub queue: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Label the agent this passenger belongs to (lower case letters, digits, . _ -), so the depot can count agents; DEPOT_GROUP is the default"
    )]
    pub group: Option<String>,
    #[arg(long, value_name = "NAME")]
    pub project: Option<String>,
    #[arg(long, value_name = "NAME")]
    pub driver: Option<String>,
    #[arg(
        long,
        value_name = "MODE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "required",
        help = "Tell the open busfactory session about the passenger; with no session nothing is submitted, unless =optional"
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
        Some(Action::Registry(action)) => {
            crate::registry_prune::run(action, cli.config.as_deref(), cli.json)
        }
        Some(Action::State(StateAction::Move { to, blobs })) => {
            crate::state_move::run(cli.config.as_deref(), &to, blobs.as_deref(), cli.json)
        }
        Some(Action::Tune {
            seat_reservations: false,
            ..
        }) => crate::tuning::run(cli.config.as_deref(), cli.json),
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
pub fn doctor(
    config: Option<&Path>,
    coordinator: Option<&str>,
    json: bool,
    fix: Option<&str>,
) -> u8 {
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
