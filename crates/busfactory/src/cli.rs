//! The command line (06 section 1) and `init`. Every subcommand and global flag parses.

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use uuid::Uuid;

/// The dashboard key map (05 section 4), short enough for `--help`.
pub const KEY_MAP: &str = "\
Keys in the dashboard:
  Tab / Shift+Tab   cycle focus (prompt, cards, log, rail)
  Enter             submit in the prompt; open the transcript on a card or log row
  j k / arrows      move selection or scroll
  x                 stop the selected run (dismiss it when finished)
  r  m  R           retry a failed run; message a run; resume a partial run
  t  a  p           lead transcript; instructor rail; oldest open permission
  y  n  a  e        in the permission modal: allow, deny, always, edit
  :  /  f           command palette; filter; follow
  A  K              drivers screen; accounts screen
  ?                 key map
  Ctrl+c            cancel the focused run; twice within 2 s quits
  q                 quit (asks for the outcome if the session did work)
  Esc               close a modal; clear the prompt";

#[derive(Parser, Debug)]
#[command(
    name = "busfactory",
    version,
    about = "Run drivers against a shared graph, in a terminal or headless",
    after_help = KEY_MAP
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,

    /// First prompt for the TUI
    pub prompt: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// A first word that is no command, followed by a word that is one of our commands or actions
/// (`busfactory <word> run x`): clap would take the first as the prompt and start a session on the
/// rest. The reason to refuse it, or `None` for every call that works as it did.
pub fn stray_command(args: &[std::ffi::OsString]) -> Option<String> {
    use clap::CommandFactory;
    let cmd = Cli::command();
    let takes_value = |long: Option<&str>, short: Option<char>| {
        cmd.get_arguments().any(|a| {
            a.get_action().takes_values()
                && ((long.is_some() && a.get_long() == long)
                    || (short.is_some() && a.get_short() == short))
        })
    };
    let mut words: Vec<&str> = Vec::new();
    let mut rest = args.iter().filter_map(|a| a.to_str());
    while let Some(arg) = rest.next() {
        if arg == "--" {
            words.extend(rest.by_ref());
        } else if let Some(long) = arg.strip_prefix("--") {
            if !long.contains('=') && takes_value(Some(long), None) {
                rest.next();
            }
        } else if let Some(short) = arg.strip_prefix('-').filter(|s| s.chars().count() == 1) {
            if takes_value(None, short.chars().next()) {
                rest.next();
            }
        } else if !arg.starts_with('-') {
            words.push(arg);
        }
        if words.len() == 2 {
            break;
        }
    }
    let [first, second] = words[..] else {
        return None;
    };
    let top: Vec<&str> = cmd
        .get_subcommands()
        .flat_map(|c| std::iter::once(c.get_name()).chain(c.get_all_aliases()))
        .chain(["help"])
        .collect();
    if top.contains(&first) {
        return None;
    }
    let mut actions = cmd
        .get_subcommands()
        .flat_map(|c| c.get_subcommands().map(|s| s.get_name()))
        .chain(top.iter().copied());
    if !actions.any(|a| a == second) {
        return None;
    }
    let distance = |a: &str, b: &str| {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, y) in b.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = (diagonal + usize::from(x != y))
                    .min(above + 1)
                    .min(row[j] + 1);
                diagonal = above;
            }
        }
        row[b.len()]
    };
    let closest = top
        .iter()
        .map(|c| (distance(first, c), *c))
        .filter(|(d, _)| *d <= 2)
        .min()
        .map_or(String::new(), |(_, c)| {
            format!(" The closest command is `busfactory {c}`.")
        });
    Some(format!(
        "busfactory has no command '{first}'.{closest} If '{first} {second} ...' is a prompt, put the whole prompt in quotes: busfactory \"{first} {second} ...\""
    ))
}

/// Options that work before or after the subcommand.
#[derive(Args, Debug, Default)]
pub struct Global {
    /// Lead model for this session (alias or id)
    #[arg(long, global = true, value_name = "ALIAS|ID")]
    pub model: Option<String>,
    /// Instructor model (alias, id or off)
    #[arg(long, global = true, value_name = "ALIAS|ID|off")]
    pub instructor: Option<String>,
    /// Navigator model (alias, id or off)
    #[arg(long, global = true, value_name = "ALIAS|ID|off")]
    pub navigator: Option<String>,
    /// Account for the lead
    #[arg(long, global = true, value_name = "NAME")]
    pub account: Option<String>,
    /// Run the session as this driver
    #[arg(long, global = true, value_name = "NAME")]
    pub driver: Option<String>,
    /// Inline driver definitions, highest precedence
    #[arg(long, global = true, value_name = "JSON")]
    pub drivers: Option<String>,
    /// default, accept-edits, dont-ask, bypass or plan
    ///
    /// bypass needs BUSFACTORY_I_KNOW=1 and skips every permission prompt. The tool allow-list is a
    /// process boundary inside busfactory and not a sandbox: a command that starts through `bash`
    /// has your full rights. `[tools] sandbox` is the optional OS sandbox for it.
    #[arg(
        long,
        global = true,
        value_name = "MODE",
        value_parser = ["default", "accept-edits", "dont-ask", "bypass", "plan"]
    )]
    pub permission_mode: Option<String>,
    /// Allow a tool for this session (repeatable)
    #[arg(long, global = true, value_name = "TOOL", action = ArgAction::Append)]
    pub allow: Vec<String>,
    /// Deny a tool for this session (repeatable)
    #[arg(long, global = true, value_name = "TOOL", action = ArgAction::Append)]
    pub deny: Vec<String>,
    /// Logbook and transfer topic
    #[arg(long, global = true, value_name = "NAME")]
    pub topic: Option<String>,
    /// Project directory
    #[arg(long, global = true, value_name = "DIR")]
    pub cwd: Option<PathBuf>,
    /// Config file override
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Machine output where it applies
    #[arg(long, global = true)]
    pub json: bool,
    /// Do not run any hooks
    #[arg(long, global = true)]
    pub no_hooks: bool,
    /// For `run`, `route resume` and `driver eval`: print what would run (the drivers as resolved, their hooks and done_when, the route) with a fingerprint, and run nothing
    #[arg(long, global = true)]
    pub plan: bool,
    /// For `run`, `route resume` and `driver eval`: refuse unless what resolves now has this fingerprint, and run exactly the definitions that were compared
    #[arg(long, global = true, value_name = "FINGERPRINT")]
    pub expect: Option<String>,
    #[arg(long, global = true, hide = true, value_name = "FILE")]
    pub frozen: Option<PathBuf>,
    /// UI theme
    #[arg(long, global = true, value_name = "NAME")]
    pub theme: Option<String>,
    /// ASCII-only UI
    #[arg(long, global = true)]
    pub ascii: bool,
    /// Turn the mouse off
    #[arg(long, global = true)]
    pub no_mouse: bool,
    /// More logging to the log file (-v, -vv)
    #[arg(short = 'v', global = true, action = ArgAction::Count)]
    pub verbose: u8,
    /// Less logging to the log file
    #[arg(short = 'q', global = true)]
    pub quiet: bool,
    /// Write a Chrome trace of commits and effects
    #[arg(long, global = true, value_name = "FILE")]
    pub trace: Option<PathBuf>,
    /// Open no control socket for `busfactory mcp --session` in this terminal session
    #[arg(long, global = true)]
    pub no_control: bool,
    /// Let a client of `busfactory mcp --allow permission` answer this session's permission prompts
    ///
    /// Off by default: a prompt is answered at the keyboard. An answer from a client is tagged
    /// and logged like everything else it sends.
    #[arg(long, global = true)]
    pub control_permission: bool,
    /// Let a driver session attach to this one through `busfactory mcp --allow attach` (#322)
    ///
    /// Off by default. The driver asks, the screen shows a code, and only a typed
    /// `/attach accept <code>` attaches it. While attached it can pull a stop you queue with
    /// `/attach stop <text>` and answer it; everything it does is tagged `mcp` and audited.
    #[arg(long, global = true)]
    pub control_attach: bool,
    /// Let a client of `busfactory mcp --allow present` put a read-only panel on this screen (#322)
    ///
    /// Off by default. The first panel of a client waits for `/attach accept <code>`; a panel
    /// is plain text, takes no key and no focus, and Esc closes it.
    #[arg(long, global = true)]
    pub control_present: bool,
}

impl Global {
    /// The project directory: `--cwd`, or where the process is.
    pub fn project_dir(&self) -> std::io::Result<PathBuf> {
        match &self.cwd {
            Some(d) => Ok(d.clone()),
            None => std::env::current_dir(),
        }
    }

    /// The XDG paths from the environment, with `--config` standing in for `BUSFACTORY_CONFIG`.
    pub fn paths(
        &self,
    ) -> Result<busfactory_core::persist::paths::Paths, busfactory_core::BusfactoryError> {
        let mut paths = busfactory_core::persist::paths::Paths::from_env()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Some(c) = &self.config {
            paths.config_override = Some(c.clone());
        }
        Ok(paths)
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Headless session, NDJSON events on stdout
    Run(RunArgs),
    /// Driver definitions
    #[command(subcommand)]
    Driver(DriverCmd),
    /// Skills the model can load on demand
    #[command(subcommand)]
    Skill(SkillCmd),
    /// Provider accounts
    #[command(subcommand)]
    Account(AccountCmd),
    /// Past sessions
    #[command(subcommand)]
    Session(SessionCmd),
    /// Transfer files
    #[command(subcommand)]
    Transfer(TransferCmd),
    /// Continuity logbooks
    #[command(subcommand)]
    Logbook(LogbookCmd),
    /// Driver memory
    #[command(subcommand)]
    Memory(MemoryCmd),
    /// Routes
    #[command(subcommand)]
    Route(RouteCmd),
    /// Recorded runs of an external CLI: list, inspect, replay offline
    #[command(subcommand)]
    Runs(RunsCmd),
    /// Claude Code sessions already open in other terminals: list them and tap in, read-only (#355)
    Sessions(SessionsArgs),
    /// Extensions for official CLIs: search, install, verify, update, test
    Extensions(ExtensionsArgs),
    /// The config file
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Print the crontab, launchd and systemd forms of the config's [[timetable]] runs (installs nothing)
    #[command(subcommand)]
    Timetable(TimetableCmd),
    /// Serve routes to an MCP client over stdio or loopback HTTP
    Mcp(McpArgs),
    /// The build and test queue on your own Docker Swarm: run, submit, wait, passengers, buses (busfactory depot --help)
    Depot(DepotArgs),
    /// Put the example routes in .busfactory/routes
    Init,
    /// Check the install and the config
    Doctor {
        /// Also print the live memory numbers of this session
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Check the depot fleet instead; --config then names the depot config
        #[arg(long, conflicts_with = "session")]
        depot: bool,
        #[arg(
            long,
            value_name = "NAME",
            requires = "depot",
            help = "With --depot: a fleet named in the depot config's [coordinators.<name>] tables"
        )]
        coordinator: Option<String>,
        #[arg(
            long,
            value_name = "ID",
            requires = "depot",
            help = "With --depot: run the fix of the check with this id, when doctor may (a change that touches no passenger); otherwise print it. ID=NODE names the node when several fail the same check"
        )]
        fix: Option<String>,
    },
    /// Print a shell completion script
    Completions { shell: Shell },
    /// Print the version
    Version,
    /// Play the scripted README session on a virtual clock (no config, keychain or network)
    #[command(hide = true)]
    Demo {
        /// Print each frame as plain text instead of drawing it
        #[arg(long)]
        text: bool,
    },
}

#[derive(Args, Debug)]
pub struct DepotArgs {
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ACTION"
    )]
    pub args: Vec<std::ffi::OsString>,
}

/// `busfactory mcp`: read-only unless these say otherwise. The surface is fixed when the process
/// starts and nothing the client sends can raise it.
#[derive(Args, Debug)]
pub struct McpArgs {
    /// Add to what the server may do (repeatable): write, gates (needs write), run, or a live
    /// session tool: session-list, session-status, session-send, session-command,
    /// session-cancel, session-transcript, permission, attach and present (#322), or
    /// depot-control (needs --depot), depot-setup (needs --depot), or one command tool each (docs/MCP.md, Command tools):
    /// route-pack, route-install, route-diff, route-manifest, route-export,
    /// driver-new, driver-import, config-init, project-init, transfer-create, logbook-new,
    /// logbook-update, memory-add, memory-index, skill-import, session-prune, extensions-test,
    /// driver-eval, config-edit
    ///
    /// Same name as the global `--allow`, which this shadows for `mcp`; the values are text in
    /// both so clap can share the argument. Each session value lists one tool that acts on a
    /// terminal session that is already open (docs/MCP.md, Live sessions). `tools` lists
    /// tool_add, tool_list, tool_remove and the extension_* tools: add and remove a tool or an
    /// extension on the running session; what a client adds asks until `/tool allow` at the
    /// keyboard, and `/mcp lock` freezes the switch (docs/MCP.md, Tools and extensions).
    #[arg(
        long,
        value_name = "CAP",
        value_parser = busfactory_core::mcp_caps::ALL,
        action = ArgAction::Append
    )]
    pub allow: Vec<String>,
    /// The live terminal session the session tools act on (its id); without it, the only one
    /// that is live, and a refusal that lists them when there are several
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// The name this process gives the live session, instead of the one its MCP client declares
    /// (BUSFACTORY_CLIENT_NAME does the same)
    ///
    /// Two sessions started from the same config declare the same name, and the session takes one
    /// connection per name, so each one needs its own.
    #[arg(long, value_name = "NAME")]
    pub client_name: Option<String>,
    /// Pre-approve a tool for runs started through MCP (repeatable)
    #[arg(long, value_name = "PATTERN", action = ArgAction::Append)]
    pub allow_tool: Vec<String>,
    /// The link file of one live CLI: serve its journey tools and nothing else
    #[arg(long, value_name = "FILE", conflicts_with_all = ["allow", "session", "client_name", "allow_tool", "http", "max_executions", "max_concurrent_executions", "max_cost_usd", "max_route_stops"])]
    pub journey_link: Option<PathBuf>,
    /// Ask the user to retype the route name before a create, an update or a run, when the
    /// client can be asked (elicit, the default), or never
    ///
    /// A client that did not declare elicitation is never asked. `never` keeps the flags as the
    /// only gate, for scripted use.
    #[arg(long, value_enum, default_value_t = ConfirmMode::Elicit)]
    pub confirm: ConfirmMode,
    /// Serve Streamable HTTP on this loopback address instead of stdio (a non-loopback address
    /// is exit 2)
    ///
    /// The bearer token comes from BUSFACTORY_MCP_TOKEN, or one is generated and printed once to
    /// stderr.
    #[arg(long, value_name = "IP:PORT")]
    pub http: Option<String>,
    /// Accept this Origin as well as the loopback ones (repeatable, needs --http)
    #[arg(long, value_name = "ORIGIN", action = ArgAction::Append, requires = "http")]
    pub origin: Vec<String>,
    /// Executions one process may start (default 10; needs --allow run)
    #[arg(long, value_name = "N")]
    pub max_executions: Option<u32>,
    /// Executions that may be live at once (default 1; needs --allow run)
    #[arg(long, value_name = "N")]
    pub max_concurrent_executions: Option<u32>,
    /// What the runs of this process may cost in total (default limits.max_cost_usd; needs --allow run)
    #[arg(long, value_name = "USD")]
    pub max_cost_usd: Option<f64>,
    /// Most stops route_create and route_update accept (default 32; needs --allow write)
    #[arg(long, value_name = "N")]
    pub max_route_stops: Option<usize>,
    /// Do not put the "written through busfactory mcp" line at the top of written routes
    #[arg(long)]
    pub no_provenance: bool,
    /// Serve the depot tools (the local build and test queue); --config then names the depot config
    #[arg(long)]
    pub depot: bool,
    #[arg(
        long,
        value_name = "NAME",
        requires = "depot",
        help = "With --depot: a fleet named in the depot config's [coordinators.<name>] tables"
    )]
    pub coordinator: Option<String>,
}

/// `busfactory mcp --confirm`.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmMode {
    Elicit,
    Never,
}

#[derive(Args, Debug, Default)]
pub struct RunArgs {
    /// The prompt; `-` or no prompt on a non-tty stdin reads it from stdin
    pub prompt: Option<String>,
    /// Run a route instead of one driver
    #[arg(long, value_name = "NAME")]
    pub route: Option<String>,
    /// Outcome to record in the transfer
    #[arg(long, value_name = "OUTCOME")]
    pub outcome: Option<String>,
    /// Play this RON script on the fake provider instead of the built-in one
    #[arg(long, value_name = "FILE")]
    pub script: Option<PathBuf>,
    /// Write msgs.jsonl, script.ron and snapshot.hash here for replay
    #[arg(long, value_name = "DIR")]
    pub record: Option<PathBuf>,
    /// Use this directory for the session instead of one under the state dir
    #[arg(long, value_name = "DIR")]
    pub session_dir: Option<PathBuf>,
    /// Continue this run of the session in `session_dir` instead of starting one (set by
    /// `session resume --run`)
    #[arg(skip)]
    pub resume: Option<busfactory_core::ShiftId>,
    /// Say yes to what this scheduled stop is held for, once; repeat for more. The person's yes,
    /// never a model's (#427); `route run|resume --approve` fills it too
    #[arg(long, value_name = "STOP")]
    pub approve: Vec<String>,
    /// Run at most this many stops of a scheduled route at once, whatever the route allows;
    /// `route run|resume --max-parallel` fills it too. It only lowers the route's own limit
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub max_parallel: Option<u32>,
    /// `route resume --applied|--not-applied`: (stop, applied)
    #[arg(skip)]
    pub reconcile: Vec<(String, bool)>,
    /// `route resume`: the scheduled run to carry on
    #[arg(skip)]
    pub carry_on: Option<Uuid>,
    #[arg(skip)]
    pub ask_approval: bool,
    /// `route run|resume --headless`: run the live stops as the headless child
    #[arg(skip)]
    pub headless: bool,
}

#[derive(Subcommand, Debug)]
pub enum DriverCmd {
    List {
        /// Names only, one per line (the completion scripts call this)
        #[arg(long, hide = true)]
        names: bool,
    },
    Show {
        name: String,
    },
    New {
        name: String,
    },
    Validate {
        path: Option<PathBuf>,
    },
    Import {
        dir: PathBuf,
    },
    Where,
    /// Completed, partial and failed runs, turns and cost of one driver, from the index
    Stats {
        name: String,
        /// Count only this many of the newest runs
        #[arg(long, value_name = "N", default_value_t = 20)]
        last: u32,
    },
    /// Run every case in .busfactory/evals/<name>/ (prompt plus done_when) against the driver; exits 1 when one fails
    Eval {
        name: String,
        /// Read the cases from this directory instead
        #[arg(long, value_name = "DIR")]
        cases: Option<PathBuf>,
        /// Seconds one run may take
        #[arg(long, value_name = "SECS", default_value_t = 600)]
        timeout: u64,
    },
}

#[derive(Subcommand, Debug)]
pub enum SkillCmd {
    List {
        /// Names only, one per line
        #[arg(long, hide = true)]
        names: bool,
    },
    Show {
        name: String,
    },
    Validate,
    /// Copy the SKILL.md files of a directory such as .claude/skills into .busfactory/skills
    Import {
        dir: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub enum AccountCmd {
    Add(AccountAdd),
    List {
        /// Names only, one per line (the completion scripts call this)
        #[arg(long, hide = true)]
        names: bool,
    },
    Show {
        name: String,
    },
    Test {
        name: String,
    },
    Remove {
        name: String,
    },
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
    /// Forget an OpenRouter key and disable the account (revoke it at OpenRouter too)
    Revoke {
        name: String,
    },
}

#[derive(Args, Debug)]
pub struct AccountAdd {
    pub name: String,
    #[arg(long, value_name = "ID")]
    pub provider: String,
    /// Read the key from stdin
    #[arg(long, group = "source")]
    pub key_stdin: bool,
    /// Read the key from this environment variable
    #[arg(long, value_name = "VAR", group = "source")]
    pub env: Option<String>,
    /// Read the key from this file
    #[arg(long, value_name = "PATH", group = "source")]
    pub file: Option<PathBuf>,
    /// Log in with OAuth instead of a key (only for providers that offer it)
    #[arg(long, group = "source")]
    pub oauth: bool,
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    #[arg(long, value_name = "TEXT")]
    pub label: Option<String>,
    /// The cloud region of a Bedrock or Vertex account
    #[arg(long, value_name = "REGION")]
    pub region: Option<String>,
    /// The Google Cloud project of a Vertex account
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
}

/// `busfactory extensions` (#286): extensions are directories read as data and never run inside busfactory.
/// They come from a local registry directory (no network) and are kept in `<data>/extensions`.
#[derive(Args, Debug)]
pub struct ExtensionsArgs {
    /// The registry directory (default: $BUSFACTORY_EXTENSION_REGISTRY, else <config>/extension-registry)
    #[arg(long, global = true, value_name = "DIR")]
    pub registry: Option<PathBuf>,
    #[command(subcommand)]
    pub cmd: ExtensionsCmd,
}

#[derive(Subcommand, Debug)]
pub enum ExtensionsCmd {
    /// Extensions in the registry whose id contains the text, newest first
    Search {
        query: String,
    },
    /// Install <id> or <id>@<version> from the registry; a refused package is quarantined
    Install {
        spec: String,
        /// An escalation to accept by name, as `update` lists them (repeatable)
        #[arg(long = "accept", value_name = "ITEM")]
        accept: Vec<String>,
    },
    /// Re-hash an installed extension and check it against revocations and the policy
    Verify {
        id: String,
    },
    /// Installed extensions, one line each
    List {
        /// Ids only, one per line
        #[arg(long, hide = true)]
        names: bool,
    },
    /// Move to the newest version in the registry (never down; a pin refuses)
    Update {
        id: String,
        #[arg(long = "accept", value_name = "ITEM")]
        accept: Vec<String>,
    },
    /// Keep an installed extension from being used
    Disable {
        id: String,
    },
    /// Undo `disable`
    Enable {
        id: String,
    },
    /// Refuse updates of an extension until it is unpinned
    Pin {
        id: String,
    },
    Unpin {
        id: String,
    },
    /// Make the previous installed version active again
    Rollback {
        id: String,
    },
    /// Delete an installed extension and its files
    Remove {
        id: String,
    },
    /// Run the recorded streams of a package directory or an installed id through its engine, offline
    Test {
        target: String,
        /// The fixtures are always run; the flag is the spelling the spec uses
        #[arg(long)]
        fixtures: bool,
    },
    /// Add a package directory to the registry, with its content hash
    Publish {
        dir: PathBuf,
    },
}

/// `busfactory sessions` (#355, phase 1 of #348): the list comes from `claude agents --json`; a tap
/// is built from hook events the session posts to a loopback endpoint of busfactory. Guidance goes only through the
/// session's documented inbox socket, after a keyboard confirmation.
#[derive(Args, Debug)]
pub struct SessionsArgs {
    #[command(subcommand)]
    pub cmd: Option<SessionsCmd>,
}

#[derive(Subcommand, Debug)]
pub enum SessionsCmd {
    /// The live sessions, one line each (the default)
    List,
    /// What one session is doing: header, graph, timeline, intent and what control is available
    Tap {
        /// A session id or a unique prefix of one, a background job id or a unique name
        session: String,
        /// Listen for the session's hook events and print the text again after each one
        #[arg(long)]
        follow: bool,
        /// The Claude Code config directory (default: CLAUDE_CONFIG_DIR, else ~/.claude)
        #[arg(long, value_name = "DIR")]
        config_dir: Option<PathBuf>,
    },
    /// Send guidance to a session over its inbox socket, after you confirm the exact text
    Send {
        /// A session id or a unique prefix of one, a background job id or a unique name
        session: String,
        /// The guidance (redacted before it leaves; 8 KiB at most)
        text: String,
        /// The Claude Code config directory (default: CLAUDE_CONFIG_DIR, else ~/.claude)
        #[arg(long, value_name = "DIR")]
        config_dir: Option<PathBuf>,
    },
    /// Put busfactory's hooks in your Claude Code or Codex config, or take them out again
    #[command(subcommand)]
    Hooks(SessionsHooksCmd),
    /// Let `busfactory sessions tap` read the end of a session's transcript (off by default)
    AllowTranscripts {
        /// The client; transcripts are read for `claude` only
        client: String,
        /// Switch it off again
        #[arg(long)]
        revoke: bool,
    },
    /// Start a run busfactory owns from a copy of a session, after you confirm the prompt
    Fork {
        /// A session id or a unique prefix of one, a background job id or a unique name
        session: String,
        /// The prompt for the copy (redacted before it leaves; 8 KiB at most)
        text: String,
        /// The Claude Code config directory (default: CLAUDE_CONFIG_DIR, else ~/.claude)
        #[arg(long, value_name = "DIR")]
        config_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionsHooksCmd {
    /// Show the exact change to the client's hooks file and ask before writing it
    Install {
        #[arg(long, value_name = "CLIENT")]
        client: String,
        #[arg(long, value_name = "DIR")]
        config_dir: Option<PathBuf>,
        /// Answer the question with yes (the diff is still printed)
        #[arg(long)]
        yes: bool,
    },
    /// Show the change that removes them and ask before writing it
    Uninstall {
        #[arg(long, value_name = "CLIENT")]
        client: String,
        #[arg(long, value_name = "DIR")]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        yes: bool,
    },
}

/// `busfactory timetable` (#391).
#[derive(Subcommand, Debug)]
pub enum TimetableCmd {
    /// Print one timetable (or every one) as a crontab line, a launchd plist and systemd units
    Print {
        /// The timetable's name; every timetable when left out
        name: Option<String>,
        /// The busfactory binary the scheduler starts (default: this one); an absolute path
        #[arg(long, value_name = "PATH")]
        bin: Option<PathBuf>,
    },
}

/// `busfactory runs` (#284): recorded runs read from `<state>/traces/<run>/`, or from `--root`. All of it
/// reads files; none of it starts a provider or a process.
#[derive(Subcommand, Debug)]
pub enum RunsCmd {
    /// Every recorded run, one line each: state, counts, edges by evidence level, cost and data quality
    List {
        /// Read runs from this directory instead of <state>/traces
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Ids only, one per line (the completion scripts call this)
        #[arg(long, hide = true)]
        names: bool,
    },
    /// One run's planned and execution graph, gaps and timeline, or one node or event of it
    Inspect {
        run: String,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// The inspector for one driver id, tool use id or attempt id
        #[arg(long, value_name = "ID", conflicts_with = "event")]
        node: Option<String>,
        /// One recorded event in full, with its payload when the trace kept it
        #[arg(long, value_name = "SEQUENCE")]
        event: Option<u64>,
        /// Timeline: only this driver's events
        #[arg(long, value_name = "ID")]
        driver_id: Option<String>,
        /// Timeline: only this tool use's events
        #[arg(long, value_name = "ID")]
        tool_use: Option<String>,
        /// Timeline: only events of this kind (tool_started, gap_detected, ...)
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Timeline: only events at this evidence level
        #[arg(long, value_parser = ["observed", "correlated", "inferred", "unavailable"])]
        level: Option<String>,
    },
    /// Replay the recorded run offline: every state transition in order, then the graph
    Replay {
        run: String,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Replay is always offline; the flag is accepted for the spelling in the spec
        #[arg(long)]
        offline: bool,
        /// Print the recorded events exactly as they are stored (JSON lines)
        #[arg(long)]
        events: bool,
    },
    /// Two recorded runs side by side: tests, latency, tokens and cost, tools, routing, outputs, git state and environment mismatches
    Compare {
        /// The run to start from (a)
        a: String,
        /// The run to compare it with (b)
        b: String,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// An evaluation result (the JSON of an `EvaluationResult`) for run a: gives its tests and revision
        #[arg(long, value_name = "FILE")]
        result_a: Option<PathBuf>,
        /// An evaluation result (JSON) for run b
        #[arg(long, value_name = "FILE")]
        result_b: Option<PathBuf>,
    },
    /// What a replay and what a rerun of one recorded run would need, and what its trace does not carry
    Repro {
        run: String,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
    },
    /// Run it again as a new attempt (not available yet; its outcome could differ from the recording)
    Rerun {
        run: String,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Run in a new, isolated attempt
        #[arg(long)]
        isolated: bool,
    },
}
#[derive(Subcommand, Debug)]
pub enum SessionCmd {
    List {
        /// Read the session directories again instead of trusting index.sqlite
        #[arg(long)]
        rebuild: bool,
        /// Ids only, one per line (the completion scripts call this)
        #[arg(long, hide = true)]
        names: bool,
    },
    Show {
        id: String,
    },
    Resume {
        id: String,
        #[arg(long, value_name = "RUN")]
        run: Option<String>,
        message: Option<String>,
        /// Play this RON script on the fake provider (for tests)
        #[arg(long, value_name = "FILE", hide = true)]
        script: Option<PathBuf>,
    },
    Export {
        id: String,
        #[arg(long, value_parser = ["md", "jsonl"])]
        format: Option<String>,
    },
    Log {
        id: String,
    },
    Replay {
        id: String,
        /// Replay on the fake provider: the recorded stream needs no other
        #[arg(long, value_parser = ["fake"], default_value = "fake")]
        provider: String,
    },
    Prune {
        #[arg(long, value_name = "AGE")]
        older_than: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum TransferCmd {
    /// Write a transfer from the topic's logbook
    Create {
        /// How the session went: SUCCEEDED, PARTIAL_PLUS, PARTIAL_MINUS or FAILED (or BUSFACTORY_OUTCOME)
        #[arg(long, value_name = "OUTCOME")]
        outcome: Option<String>,
        /// Instead of the logbook's Goal
        #[arg(long, value_name = "TEXT")]
        goal: Option<String>,
        /// Instead of the logbook's first In Progress item
        #[arg(long, value_name = "TEXT")]
        now: Option<String>,
    },
    /// The transfers of --topic, or of every topic, newest first
    List,
    /// A transfer, by default the newest
    Show { path: Option<PathBuf> },
}

#[derive(Subcommand, Debug)]
pub enum LogbookCmd {
    Show,
    New {
        topic: String,
    },
    Update {
        section: String,
        text: String,
        /// Add to the section instead of replacing it
        #[arg(long)]
        append: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum MemoryCmd {
    Recall {
        query: String,
        #[arg(short = 'k', value_name = "N")]
        k: Option<u32>,
    },
    Add {
        text: String,
        #[arg(long = "type", value_name = "TYPE")]
        kind: Option<String>,
        #[arg(long, value_name = "SCOPE")]
        scope: Option<String>,
    },
    Index,
}

#[derive(Subcommand, Debug)]
pub enum RouteCmd {
    List {
        /// Names only, one per line (the completion scripts call this)
        #[arg(long, hide = true)]
        names: bool,
    },
    /// Check a route (a name or a .toml path), or every route when none is given
    Validate {
        /// A route name or the path of a .toml file
        target: Option<String>,
    },
    /// Print a route: its stops, prompts, gates and retries
    Show { name: String },
    /// Put routes into one .busfactory bundle file (a plain tar) to share
    Pack {
        /// The routes to put in, by name
        #[arg(required = true)]
        names: Vec<String>,
        /// The bundle to write: <name>.busfactory
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: PathBuf,
        /// A line saying what the bundle is for (the manifest's description)
        #[arg(long, value_name = "TEXT", default_value = "")]
        description: String,
        /// Also put in the project or user definitions of the drivers the routes name
        #[arg(long)]
        with_drivers: bool,
        /// Replace the output file if it exists
        #[arg(long)]
        force: bool,
    },
    /// Unpack a .busfactory bundle into the project's routes (or the user's with --user)
    Install {
        /// The bundle file
        file: PathBuf,
        /// Into the user's routes directory instead of the project's
        #[arg(long)]
        user: bool,
        /// Replace route or driver files that are already there
        #[arg(long)]
        force: bool,
        /// `gates`: trust the bundle's gates and driver hooks (shell commands that run as you)
        #[arg(long, value_name = "WHAT", value_parser = ["gates"])]
        allow: Vec<String>,
    },
    /// Compile a route (a name or a .toml path) and print its plan; nothing runs
    Plan {
        target: String,
        /// Print the plan and run nothing (required: running a plan is the scheduler's, #288)
        #[arg(long)]
        dry_run: bool,
        /// A saved plan (`plan --dry-run --json`) this one must match; exit 13 when it does not
        #[arg(long, value_name = "FILE")]
        locked: Option<PathBuf>,
        /// How many sessions are attached right now, to compare with what the plan needs (overrides what a live session says; without it the live session is asked)
        #[arg(long, value_name = "N")]
        attached_now: Option<usize>,
        /// The live session to ask how many are attached (default: the only live one)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// Compare two routes or saved plans (names, .toml paths or .json plans)
    Diff { a: String, b: String },
    /// Print the journey-manifest.json a run of the route starts from
    Manifest {
        target: String,
        /// The task input, or - to read it from stdin; only its hash and length are kept
        #[arg(long, value_name = "TEXT")]
        input: Option<String>,
        /// The recorded run this one executes again; the manifest marks it a rerun, a new run
        #[arg(long, value_name = "RUN")]
        rerun_of: Option<String>,
    },
    /// Show, then write with --apply, the route's native drivers as Claude Code agent files
    Export {
        target: String,
        /// Where the files go, relative to the project (default .claude/agents)
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Write the files: the hash the preview printed
        #[arg(long, value_name = "HASH")]
        apply: Option<String>,
    },
    /// Run a route on the scheduler, journaled, so a stopped run can be resumed
    Run {
        name: String,
        input: String,
        /// Say yes to what this stop is held for, once; repeat for more (route plan lists them)
        #[arg(long, value_name = "STOP")]
        approve: Vec<String>,
        /// Run at most this many stops at once, below the route's own limit
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        max_parallel: Option<u32>,
        /// Run the live stops as the headless child: a permission prompt is a denial and [live] mcp gives nothing
        #[arg(long)]
        headless: bool,
        /// Play this RON script on the fake provider (for tests)
        #[arg(long, value_name = "FILE", hide = true)]
        script: Option<PathBuf>,
    },
    /// Show a route with live stops and say yes to exactly this version of it, at a keyboard
    Approve { name: String },
    /// The journeys running now in terminals of this user, and those that ended to wait for an approval
    Ps,
    /// Stop a journey that another busfactory process owns
    Stop { journey: Uuid },
    /// Carry on a stopped or interrupted run, by the id its report gave
    Resume {
        journey_id: Uuid,
        /// Say yes to what this stop is held for, once; repeat for more
        #[arg(long, value_name = "STOP")]
        approve: Vec<String>,
        /// This stop that was cut off did happen
        #[arg(long, value_name = "STOP")]
        applied: Vec<String>,
        /// This stop that was cut off did not happen, so it may run again
        #[arg(long, value_name = "STOP")]
        not_applied: Vec<String>,
        /// Run at most this many stops at once, below the route's own limit
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        max_parallel: Option<u32>,
        /// Run the live stops as the headless child: a permission prompt is a denial and [live] mcp gives nothing
        #[arg(long)]
        headless: bool,
        /// Play this RON script on the fake provider (for tests)
        #[arg(long, value_name = "FILE", hide = true)]
        script: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Print where the user config and the project settings live
    Path,
    /// Print the merged config
    Show,
    /// Write a default config.toml
    Init,
    /// Check the user and project files
    Validate,
    /// Open the user config in $EDITOR
    Edit,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// Every path in 06 section 1, one per line.
    const COMMANDS: &[&str] = &[
        "run",
        "depot",
        "driver list",
        "driver show",
        "driver new",
        "driver validate",
        "driver import",
        "driver where",
        "driver stats",
        "driver eval",
        "skill list",
        "skill show",
        "skill validate",
        "skill import",
        "account add",
        "account list",
        "account show",
        "account test",
        "account remove",
        "account revoke",
        "account enable",
        "account disable",
        "session list",
        "session show",
        "session resume",
        "session export",
        "session log",
        "session replay",
        "session prune",
        "transfer create",
        "transfer list",
        "transfer show",
        "logbook show",
        "logbook new",
        "logbook update",
        "memory recall",
        "memory add",
        "memory index",
        "route list",
        "route validate",
        "route show",
        "route run",
        "route approve",
        "route ps",
        "route stop",
        "route resume",
        "route pack",
        "route install",
        "route plan",
        "route diff",
        "route manifest",
        "route export",
        "runs list",
        "runs inspect",
        "runs replay",
        "runs compare",
        "runs repro",
        "runs rerun",
        "sessions list",
        "sessions tap",
        "sessions send",
        "sessions hooks install",
        "sessions hooks uninstall",
        "sessions allow-transcripts",
        "sessions fork",
        "extensions search",
        "extensions install",
        "extensions verify",
        "extensions list",
        "extensions update",
        "extensions disable",
        "extensions enable",
        "extensions pin",
        "extensions unpin",
        "extensions rollback",
        "extensions remove",
        "extensions test",
        "extensions publish",
        "init",
        "timetable print",
        "config path",
        "config show",
        "config init",
        "config validate",
        "config edit",
        "mcp",
        "doctor",
        "completions",
        "version",
    ];

    const GLOBAL_FLAGS: &[&str] = &[
        "model",
        "instructor",
        "navigator",
        "account",
        "driver",
        "drivers",
        "permission-mode",
        "allow",
        "deny",
        "topic",
        "cwd",
        "config",
        "json",
        "no-hooks",
        "theme",
        "ascii",
        "no-mouse",
        "trace",
        "no-control",
        "control-permission",
        "control-attach",
        "control-present",
    ];

    fn leaves(cmd: &clap::Command, prefix: &str, out: &mut Vec<String>) {
        let subs: Vec<_> = cmd
            .get_subcommands()
            .filter(|s| s.get_name() != "help" && !s.is_hide_set())
            .collect();
        if subs.is_empty() {
            out.push(prefix.trim().to_owned());
        }
        for s in subs {
            leaves(s, &format!("{prefix} {}", s.get_name()), out);
        }
    }

    #[test]
    fn clap_accepts_the_definition() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_subcommand_in_the_spec_exists_and_nothing_else_does() {
        let mut found = Vec::new();
        leaves(&Cli::command(), "", &mut found);
        // `driver`, `session` ... are not leaves of their own: only their children count.
        found.retain(|p| !p.is_empty());
        let mut want: Vec<String> = COMMANDS.iter().map(|s| (*s).to_owned()).collect();
        found.sort();
        want.sort();
        assert_eq!(found, want);
    }

    #[test]
    fn every_global_flag_exists_and_short_forms_count() {
        let root = Cli::command();
        for f in GLOBAL_FLAGS {
            let a = root
                .get_arguments()
                .find(|a| a.get_long() == Some(f))
                .unwrap_or_else(|| panic!("--{f} missing"));
            assert!(a.is_global_set(), "--{f} is not global");
        }
        for s in ['v', 'q'] {
            assert!(
                root.get_arguments().any(|a| a.get_short() == Some(s)),
                "-{s}"
            );
        }
    }

    #[test]
    fn help_works_for_the_root_and_every_subcommand() {
        let mut paths = Vec::new();
        leaves(&Cli::command(), "", &mut paths);
        for p in std::iter::once(String::new()).chain(paths) {
            let mut argv = vec!["busfactory".to_owned()];
            argv.extend(p.split_whitespace().map(str::to_owned));
            argv.push("--help".into());
            let err = Cli::try_parse_from(&argv).unwrap_err();
            assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp, "{argv:?}");
        }
    }

    #[test]
    fn global_flags_work_before_and_after_the_subcommand() {
        for argv in [
            ["busfactory", "--model", "haiku", "--json", "run", "hi"].as_slice(),
            ["busfactory", "run", "hi", "--model", "haiku", "--json"].as_slice(),
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            assert_eq!(cli.global.model.as_deref(), Some("haiku"));
            assert!(cli.global.json);
            let Some(Command::Run(r)) = cli.command else {
                panic!("not run")
            };
            assert_eq!(r.prompt.as_deref(), Some("hi"));
        }
    }

    #[test]
    fn a_bare_prompt_is_the_tui_prompt_and_verbosity_counts() {
        let cli = Cli::try_parse_from(["busfactory", "-vv", "fix the build"]).unwrap();
        assert_eq!(cli.prompt.as_deref(), Some("fix the build"));
        assert_eq!(cli.global.verbose, 2);
        assert!(cli.command.is_none());
    }

    #[test]
    fn repeatable_flags_and_account_sources() {
        let cli = Cli::try_parse_from([
            "busfactory",
            "--allow",
            "bash(cargo *)",
            "--allow",
            "edit",
            "--deny",
            "web",
            "account",
            "add",
            "work",
            "--provider",
            "anthropic",
            "--env",
            "MY_KEY",
            "--label",
            "Work",
        ])
        .unwrap();
        assert_eq!(cli.global.allow, ["bash(cargo *)", "edit"]);
        assert_eq!(cli.global.deny, ["web"]);
        let Some(Command::Account(AccountCmd::Add(a))) = cli.command else {
            panic!()
        };
        assert_eq!(a.env.as_deref(), Some("MY_KEY"));
        assert!(Cli::try_parse_from([
            "busfactory",
            "account",
            "add",
            "w",
            "--provider",
            "p",
            "--env",
            "X",
            "--key-stdin"
        ])
        .is_err());
    }

    #[test]
    fn doctor_takes_a_session_and_the_name_helpers_parse() {
        let cli = Cli::try_parse_from([
            "busfactory",
            "doctor",
            "--session",
            "01JC0000000000000000000000",
        ])
        .unwrap();
        let Some(Command::Doctor {
            session,
            depot: false,
            ..
        }) = cli.command
        else {
            panic!()
        };
        assert_eq!(session.as_deref(), Some("01JC0000000000000000000000"));
        for sub in ["driver", "account", "session", "route"] {
            assert!(
                Cli::try_parse_from(["busfactory", sub, "list", "--names"]).is_ok(),
                "{sub}"
            );
        }
    }

    #[test]
    fn the_root_help_ends_with_the_key_map() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("Keys in the dashboard"), "{help}");
        assert!(help
            .trim_end()
            .ends_with("Esc               close a modal; clear the prompt"));
    }

    #[test]
    fn a_bad_permission_mode_is_a_usage_error() {
        let err =
            Cli::try_parse_from(["busfactory", "--permission-mode", "yolo", "doctor"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn a_first_word_that_is_no_command_before_a_command_is_stray() {
        let stray = |args: &[&str]| {
            stray_command(
                &args
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect::<Vec<_>>(),
            )
        };
        for args in [
            ["zzz", "run", "x"].as_slice(),
            ["zzz", "list"].as_slice(),
            ["--model", "haiku", "zzz", "show"].as_slice(),
            ["-vv", "zzz", "doctor"].as_slice(),
        ] {
            assert!(
                stray(args).is_some_and(|m| m.contains("in quotes")),
                "{args:?}"
            );
        }
        for args in [
            [].as_slice(),
            ["fix the build"].as_slice(),
            ["zzz"].as_slice(),
            ["zzz", "tests"].as_slice(),
            ["run", "fix"].as_slice(),
            ["route", "list"].as_slice(),
            ["--model", "run", "doctor"].as_slice(),
            ["--model=haiku", "run", "hi"].as_slice(),
            ["help", "run"].as_slice(),
            ["--cwd", "/some/dir", "route", "run", "ship", "x"].as_slice(),
            ["--cwd", "/some/dir", "route", "resume", "id"].as_slice(),
            ["--", "fix the", "build"].as_slice(),
        ] {
            assert_eq!(stray(args), None, "{args:?}");
        }
    }

    #[test]
    fn mcp_allow_takes_exactly_the_capabilities_the_keyboard_can_switch_on() {
        let command = Cli::command();
        let mcp = command.find_subcommand("mcp").unwrap();
        let allow = mcp.get_arguments().find(|a| a.get_id() == "allow").unwrap();
        let taken: Vec<String> = allow
            .get_possible_values()
            .iter()
            .map(|v| v.get_name().to_owned())
            .collect();
        let known: Vec<String> = busfactory_core::mcp_caps::ALL
            .iter()
            .map(|c| (*c).to_owned())
            .collect();
        assert_eq!(taken, known);
    }
}
