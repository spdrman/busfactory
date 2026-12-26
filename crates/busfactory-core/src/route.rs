//! Routes (01 section 8.4): a named chain of delegations in `.busfactory/routes/<name>.toml`.
//!
//! This file is the format and the chain logic: parsing, the `{{...}}` templates, where the files
//! live, and `execute`, which walks the stops against a `StopHost`. The host is what actually
//! starts a journey and runs a gate; the `route` tool is the real one and a test brings its own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::DriverName;
use crate::mcp_tools::ToolId;
use crate::persist::fs::{create_private_dir, write_atomic};
use crate::persist::time::rfc3339;
use crate::run::ShiftStatus;

pub mod bundle;

/// The four chains shipped as examples (`assets/routes/`), installed by `busfactory init`.
pub const EXAMPLES: [(&str, &str); 4] = [
    ("fix", include_str!("../assets/routes/fix.toml")),
    ("build", include_str!("../assets/routes/build.toml")),
    ("review", include_str!("../assets/routes/review.toml")),
    ("explore", include_str!("../assets/routes/explore.toml")),
];

/// The most a stop may be retried; a larger `retry:N` is a mistake in the file.
const MAX_RETRIES: u32 = 5;

/// How much of a failed stop's text is passed to the re-run as the reason.
const REASON_BYTES: usize = 2048;

pub mod compile;
pub mod cost_words;
pub mod distribution;
pub mod driver_handoff;
pub mod durable;
pub mod edit;
pub mod graph;
pub mod host;
pub mod jev;
pub mod manifest;
pub mod matrix;
pub mod native;
pub mod sched;
pub mod timeline;

#[derive(Clone, PartialEq, Debug)]
pub struct Route {
    pub name: String,
    pub description: String,
    pub stops: Vec<Stop>,
    /// The author's label for this version of the file (`revision = "1.0.0"`), shown in a plan.
    pub revision: Option<String>,
    /// `[[connection]]`: explicit, typed connections. With none, the stops are the chain they always were.
    pub connections: Vec<Connection>,
    /// `[limits]`: the envelope a route scheduler holds the whole route to.
    pub limits: Option<RouteLimits>,
    /// `[approvals] required_for`: what needs a person's yes before it happens.
    pub approvals: Vec<Capability>,
    pub live: Option<LiveConfig>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct LiveConfig {
    pub permission_mode: crate::live::PermissionMode,
    pub mcp: Vec<crate::live::LiveCap>,
    pub max_cost_usd: Option<f64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stop {
    pub live: bool,
    /// Overrides the driver's model for this stop (#309).
    pub model: Option<String>,
    /// The stop's key (`Route::key`), worked out once when the file is read.
    pub key: String,
    pub driver: DriverName,
    pub prompt: String,
    /// A hook-style command; exit 2 blocks the chain.
    pub gate: Option<String>,
    /// `on_fail = "retry:N"`: when this stop fails, the stop before it and this one run again,
    /// at most `N` times.
    pub retries: u32,
    /// A name for the stop when its driver is not enough (the same driver twice). The stop's key
    /// is this, or the driver.
    pub id: Option<DriverName>,
    pub runtime: Runtime,
    /// As written; `Route::native` says how it resolved.
    pub mode: Mode,
    /// The key of the stop that launches this one.
    pub parent: Option<String>,
    pub requires: Vec<Capability>,
    pub isolation: StopIsolation,
    pub output: Output,
    /// Which attached sessions the stop may use (#479): a glob over session names, or `model:<name>`.
    pub attach_to: Option<String>,
}

/// Where a stop runs. `busfactory` is this binary's own journey loop. `cli.claude` is the official Claude
/// Code CLI started as a process, which the #281 spike proved and #285 gates; it compiles and
/// plans, and does not run yet. The id is provisional: extensions get their names in #286, and
/// the spike found a vendor's product name can't be part of one.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize, TS,
)]
pub enum Runtime {
    #[default]
    #[serde(rename = "busfactory")]
    Busfactory,
    #[serde(rename = "cli.claude")]
    ClaudeCli,
    /// The driver session attached to this busfactory session (#322, #353): the stop is handed to it
    /// through `next_stop` and comes back as a `stop_result`.
    #[serde(rename = "attached")]
    Attached,
    /// The official Codex CLI (#357). Plans, and does not run until the route scheduler (#288).
    #[serde(rename = "cli.codex")]
    CodexCli,
    /// The official Gemini CLI (#358). Plans, and does not run until the route scheduler (#288).
    #[serde(rename = "cli.gemini")]
    GeminiCli,
    /// OpenRouter, the one direct API runtime (#359): its own key, its own billing, and never a
    /// silent fallback for a CLI that is missing.
    #[serde(rename = "openrouter")]
    OpenRouter,
}

impl Runtime {
    pub fn as_str(self) -> &'static str {
        match self {
            Runtime::Busfactory => "busfactory",
            Runtime::ClaudeCli => "cli.claude",
            Runtime::Attached => "attached",
            Runtime::CodexCli => "cli.codex",
            Runtime::GeminiCli => "cli.gemini",
            Runtime::OpenRouter => "openrouter",
        }
    }
}

/// Who owns a stop's execution (spec section 2.3). `native` is a subagent inside its parent's
/// vendor process; `busfactory_managed` is a journey busfactory starts and tracks itself; `native_or_managed`
/// lets the routing policy (`jev`) pick, deterministically.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    BusfactoryManaged,
    Native,
    NativeOrManaged,
}

/// What a stop needs to be allowed to do, and what `[approvals]` can hold back. Each one maps to
/// the driver tools that grant it (`compile::capability_problems`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    RepoRead,
    RepoWrite,
    Shell,
    Network,
    AssignDriver,
    NetworkWrite,
    GitMerge,
    DestructiveTool,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::RepoRead => "repo_read",
            Capability::RepoWrite => "repo_write",
            Capability::Shell => "shell",
            Capability::Network => "network",
            Capability::AssignDriver => "assign_driver",
            Capability::NetworkWrite => "network_write",
            Capability::GitMerge => "git_merge",
            Capability::DestructiveTool => "destructive_tool",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopIsolation {
    #[default]
    None,
    GitWorktree,
}

/// What a stop hands on: its summary text, a JSON artifact a connection can check
/// (`<stop>.artifact_valid`), or nothing (`none`, #496): the stop is a leaf on purpose, so
/// validation does not warn that no later stop reads its summary.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    #[default]
    Summary,
    Json,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RouteLimits {
    pub max_driver_shifts: Option<u32>,
    pub max_parallel: Option<u32>,
    pub max_wall_seconds: Option<u32>,
}

/// One `[[connection]]`: control passes `from` -> `to` when `when` holds. A connection back to an earlier
/// stop is a loop and needs `max_iterations`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Connection {
    pub from: String,
    pub to: String,
    pub when: graph::Cond,
    pub max_iterations: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum RouteError {
    #[error("not valid TOML: {0}")]
    Toml(String),
    #[error("a route needs at least one [[stop]]")]
    NoStops,
    #[error("stop {stop}: {why}")]
    Stop { stop: usize, why: String },
    #[error("bundle refused: {0}")]
    Bundle(String),
    #[error("{0}")]
    File(String),
    /// Something about the file as a whole: a connection, the limits, the approvals.
    #[error("{0}")]
    Invalid(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema_version: Option<String>,
    name: Option<String>,
    #[serde(default)]
    description: String,
    revision: Option<String>,
    #[serde(default, rename = "stop")]
    stops: Vec<RawStop>,
    #[serde(default, rename = "connection")]
    connections: Vec<RawConnection>,
    limits: Option<RouteLimits>,
    approvals: Option<RawApprovals>,
    live: Option<RawLive>,
    /// `[ui]`: where the designer put each stop's node. Nothing here reads it.
    #[serde(default, rename = "ui")]
    _ui: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLive {
    #[serde(default)]
    permission_mode: crate::live::PermissionMode,
    #[serde(default)]
    mcp: Vec<crate::live::LiveCap>,
    max_cost_usd: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStop {
    #[serde(default)]
    live: bool,
    driver: String,
    prompt: String,
    model: Option<String>,
    gate: Option<String>,
    on_fail: Option<String>,
    id: Option<String>,
    #[serde(default)]
    runtime: Runtime,
    #[serde(default)]
    mode: Mode,
    parent: Option<String>,
    #[serde(default)]
    requires: Vec<Capability>,
    #[serde(default)]
    isolation: StopIsolation,
    #[serde(default)]
    output: Output,
    attach_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConnection {
    from: String,
    to: String,
    when: Option<String>,
    max_iterations: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApprovals {
    #[serde(default)]
    required_for: Vec<Capability>,
}

/// One `{{...}}` in a prompt.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Var {
    Input,
    Prev,
    Stop(String),
}

fn var(key: &str) -> Option<Var> {
    match key {
        "input" => Some(Var::Input),
        "prev.summary" => Some(Var::Prev),
        _ => {
            let driver = key.strip_prefix("stops.")?.strip_suffix(".summary")?;
            DriverName::new(driver)
                .ok()
                .map(|a| Var::Stop(a.to_string()))
        }
    }
}

/// The key of each stop from its `(driver, id)`: the id, else the driver when no other stop has that
/// driver, else `<driver>#<n>`.
fn stop_keys<'a>(stops: impl Iterator<Item = (&'a str, Option<&'a str>)> + Clone) -> Vec<String> {
    let mut by_driver: BTreeMap<&str, usize> = BTreeMap::new();
    for (driver, _) in stops.clone() {
        *by_driver.entry(driver).or_default() += 1;
    }
    stops
        .enumerate()
        .map(|(i, (driver, id))| match id {
            Some(id) => id.to_owned(),
            None if by_driver[driver] == 1 => driver.to_owned(),
            None => format!("{driver}#{}", i + 1),
        })
        .collect()
}

/// Calls `f` with the text before each `{{key}}` and then the key; the last call has an empty key
/// for the tail. `Err` is a `{{` that never closes.
fn scan<'a>(template: &'a str, mut f: impl FnMut(&'a str, Option<&'a str>)) -> Result<(), ()> {
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let close = after.find("}}").ok_or(())?;
        f(&rest[..open], Some(after[..close].trim()));
        rest = &after[close + 2..];
    }
    f(rest, None);
    Ok(())
}

impl Route {
    /// Parses `text`; `stem` is the file name without `.toml` and is the name when the file has
    /// none. Every template is checked here, so a typo fails when the file is read and not in the
    /// middle of a chain.
    pub fn parse(stem: &str, text: &str) -> Result<Self, RouteError> {
        let file: File = toml::from_str(text).map_err(|e| RouteError::Toml(e.to_string()))?;
        if file.stops.is_empty() {
            return Err(RouteError::NoStops);
        }
        // With connections the order of the file is not the order of the journey, so which stop comes
        // before which is the graph's to say (`graph::check`), not the loop's.
        let routed = !file.connections.is_empty();
        let has_live = file.stops.iter().any(|s| s.live);
        let mut stops: Vec<Stop> = Vec::new();
        for (i, raw) in file.stops.into_iter().enumerate() {
            let n = i + 1;
            let bad = |why: String| RouteError::Stop { stop: n, why };
            let driver = DriverName::new(&raw.driver).map_err(|e| bad(e.to_string()))?;
            if raw.prompt.trim().is_empty() {
                return Err(bad("the prompt is empty".into()));
            }
            if raw.live && raw.runtime != Runtime::ClaudeCli {
                return Err(bad("live = true needs runtime = \"cli.claude\"".into()));
            }
            if raw.live && raw.mode == Mode::Native {
                return Err(bad(
                    "a native stop is a subagent of its parent and has no CLI of its own, so it cannot be live".into(),
                ));
            }
            let mut seen = Vec::new();
            scan(&raw.prompt, |_, key| seen.extend(key))
                .map_err(|()| bad("a `{{` is never closed".into()))?;
            for key in seen {
                match var(key) {
                    None => return Err(bad(format!("unknown template `{{{{{key}}}}}`"))),
                    Some(Var::Prev) if i == 0 && !routed => {
                        return Err(bad("the first stop has no `{{prev.summary}}`".into()))
                    }
                    Some(Var::Stop(a)) if !routed && !stops.iter().any(|s| s.answers_to(&a)) => {
                        return Err(bad(format!(
                            "`{key}` names a stop that does not come before this one"
                        )))
                    }
                    Some(_) => {}
                }
            }
            let retries = match raw.on_fail.as_deref() {
                None => 0,
                Some(v) => v
                    .strip_prefix("retry:")
                    .and_then(|n| n.trim().parse::<u32>().ok())
                    .filter(|n| (1..=MAX_RETRIES).contains(n))
                    .ok_or_else(|| {
                        bad(format!(
                            "on_fail {v:?}: want retry:N with N from 1 to {MAX_RETRIES}"
                        ))
                    })?,
            };
            if raw.gate.as_deref().is_some_and(|g| g.trim().is_empty()) {
                return Err(bad("the gate is empty".into()));
            }
            if let Some(gate) = raw.gate.as_deref().filter(|_| has_live) {
                const LINES: usize = 200;
                const BYTES: usize = 8 * 1024;
                let (lines, bytes) = (gate.lines().count(), gate.len());
                if lines > LINES || bytes > BYTES {
                    return Err(bad(format!(
                        "the gate has {lines} lines and {bytes} bytes. A person has to read it before a route with live stops runs, so it may have at most {LINES} lines and {BYTES} bytes: put the rest into a script and call that"
                    )));
                }
            }
            let id = raw
                .id
                .as_deref()
                .map(|id| {
                    DriverName::new(id)
                        .map_err(|_| bad(format!("id {id:?}: want [a-z0-9][a-z0-9_-]{{0,63}}")))
                })
                .transpose()?;
            if let Some(p) = &raw.attach_to {
                if raw.runtime != Runtime::Attached {
                    return Err(bad("attach_to: only a stop with runtime = \"attached\" picks attached sessions".into()));
                }
                crate::attach_pool::check_attach_to(p).map_err(bad)?;
            }
            // It ends up on a command line, so it is a name and never a flag.
            if raw.model.as_deref().is_some_and(|m| {
                m == "inherit"
                    || m.len() > 128
                    || !m.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || !m
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-:/[]".contains(c))
            }) {
                return Err(bad(
                    "model: want a model name or alias (leave it out to use the driver's)".into(),
                ));
            }
            stops.push(Stop {
                model: raw.model,
                key: String::new(),
                driver,
                prompt: raw.prompt,
                gate: raw.gate,
                retries,
                id,
                runtime: raw.runtime,
                mode: raw.mode,
                parent: raw.parent,
                requires: raw.requires,
                isolation: raw.isolation,
                output: raw.output,
                attach_to: raw.attach_to,
                live: raw.live,
            });
        }
        let keys = stop_keys(
            stops
                .iter()
                .map(|s| (s.driver.as_str(), s.id.as_ref().map(DriverName::as_str))),
        );
        for (s, key) in stops.iter_mut().zip(keys) {
            s.key = key;
        }
        if let Some(v) = file.schema_version.as_deref().filter(|v| *v != "1") {
            return Err(RouteError::Invalid(format!(
                "schema_version {v:?}: this busfactory reads \"1\" (or no schema_version at all)"
            )));
        }
        let mut connections = Vec::new();
        for (i, r) in file.connections.into_iter().enumerate() {
            let when = r.when.as_deref().unwrap_or("");
            let when = if when.trim().is_empty() {
                graph::Cond::Is {
                    stop: r.from.clone(),
                    what: graph::Pred::Completed,
                }
            } else {
                graph::Cond::parse(when).map_err(|why| {
                    RouteError::Invalid(format!("connection {}: when: {why}", i + 1))
                })?
            };
            connections.push(Connection {
                from: r.from,
                to: r.to,
                when,
                max_iterations: r.max_iterations,
            });
        }
        let any_live = stops.iter().any(|s| s.live);
        if any_live && cfg!(windows) {
            return Err(RouteError::Invalid(
                "a live stop needs a pty host, which this platform does not have".into(),
            ));
        }
        if file.live.is_some() && !any_live {
            return Err(RouteError::Invalid(
                "[live] is for a route with a live stop (live = true on a cli.claude stop)".into(),
            ));
        }
        if let Some(usd) = file.live.as_ref().and_then(|l| l.max_cost_usd) {
            if !(usd.is_finite() && usd > 0.0) {
                return Err(RouteError::Invalid(format!(
                    "live.max_cost_usd = {usd}: want a number above 0"
                )));
            }
        }
        let live = any_live.then(|| {
            let table = file.live.unwrap_or(RawLive {
                permission_mode: crate::live::PermissionMode::default(),
                mcp: Vec::new(),
                max_cost_usd: None,
            });
            let mut mcp = table.mcp;
            mcp.sort();
            mcp.dedup();
            LiveConfig {
                permission_mode: table.permission_mode,
                mcp,
                max_cost_usd: table.max_cost_usd,
            }
        });
        let wf = Self {
            name: file.name.unwrap_or_else(|| stem.to_owned()),
            description: file.description,
            stops,
            revision: file.revision,
            connections,
            limits: file.limits,
            approvals: file.approvals.map(|a| a.required_for).unwrap_or_default(),
            live,
        };
        if let Some(i) = (0..wf.stops.len()).find(|&i| wf.stops[i].live && wf.native(i)) {
            return Err(RouteError::Stop {
                stop: i + 1,
                why: "a native stop is a subagent of its parent and has no CLI of its own, so it cannot be live".into(),
            });
        }
        graph::check(&wf)?;
        Ok(wf)
    }

    /// The stop's key: its `id`, else its driver when no other stop has that driver, else
    /// `<driver>#<n>` (a `#` no name can hold, so a key never collides with one).
    pub fn key(&self, i: usize) -> &str {
        &self.stops[i].key
    }

    /// The index of the stop whose key is `key`.
    pub fn index(&self, key: &str) -> Option<usize> {
        self.stops.iter().position(|s| s.key == key)
    }

    /// Whether stop `i` runs as a native subagent inside its parent's vendor process. `native` says
    /// so; `native_or_managed` is decided by the routing policy (`jev::resolve_mode`).
    pub fn native(&self, i: usize) -> bool {
        let s = &self.stops[i];
        let parent = s
            .parent
            .as_deref()
            .and_then(|p| self.index(p))
            .map(|p| self.stops[p].runtime);
        jev::resolve_mode(s.mode, s.runtime, parent) == Mode::Native
    }

    /// The stop whose summary `read` (`prev.summary` or `stops.<key>.summary`) means in the prompt
    /// of stop `i`. In a chain `prev` is the last stop busfactory ran before this one and a key the
    /// last earlier stop it names; with connections `prev` is the one stop a connection comes from and a key
    /// is that stop's.
    pub fn source(&self, i: usize, read: &str) -> Option<usize> {
        let wanted = match var(read)? {
            Var::Input => return None,
            Var::Prev => None,
            Var::Stop(k) => Some(k),
        };
        if self.connections.is_empty() {
            let earlier = (0..i).rev().filter(|&j| !self.native(j));
            return match wanted {
                None => earlier.into_iter().next(),
                Some(k) => earlier.into_iter().find(|&j| self.stops[j].answers_to(&k)),
            };
        }
        match wanted {
            None => {
                let me = self.key(i);
                let mut from = self
                    .connections
                    .iter()
                    .filter(|r| r.to == me && r.max_iterations.is_none());
                match (from.next(), from.next()) {
                    (Some(r), None) => self.index(&r.from),
                    _ => None,
                }
            }
            Some(k) => self.index(&k),
        }
    }

    pub fn runs_without_lead(&self) -> bool {
        !self.stops.is_empty()
            && self
                .stops
                .iter()
                .all(|s| s.live || s.runtime == Runtime::Attached)
    }

    /// Whether a stop hands its work to the attached driver session (#353). Only the interactive
    /// session started with `--control-attach` has one to give it to.
    pub fn uses_attached(&self) -> bool {
        self.stops.iter().any(|s| s.runtime == Runtime::Attached)
    }

    /// What about stop `i` itself the chain runner can't run yet, if anything.
    pub fn plan_only_stop(&self, i: usize) -> Vec<&'static str> {
        let s = &self.stops[i];
        let mut uses = Vec::new();
        if !matches!(s.runtime, Runtime::Busfactory | Runtime::Attached) {
            uses.push("a runtime other than busfactory");
        }
        if s.mode != Mode::BusfactoryManaged || s.parent.is_some() {
            uses.push("mode or parent");
        }
        if s.isolation != StopIsolation::None {
            uses.push("isolation");
        }
        uses
    }

    /// Why this route can be planned but not run today, if it can't. The chain runner runs a
    /// chain of busfactory runs; everything else (connections, envelopes, approvals, other runtimes, native
    /// or isolated stops) is the route scheduler's (#288), and refusing here is what keeps a journey from
    /// starting with half of what the file asks for.
    pub fn plan_only(&self) -> Option<String> {
        let mut uses: Vec<&str> = Vec::new();
        if !self.connections.is_empty() {
            uses.push("[[connection]]");
        }
        if self.limits.is_some() {
            uses.push("[limits]");
        }
        if !self.approvals.is_empty() {
            uses.push("[approvals]");
        }
        let stops: Vec<_> = (0..self.stops.len())
            .flat_map(|i| self.plan_only_stop(i))
            .collect();
        for what in [
            "a runtime other than busfactory",
            "mode or parent",
            "isolation",
        ] {
            if stops.contains(&what) {
                uses.push(what);
            }
        }
        (!uses.is_empty()).then(|| {
            format!(
                "route {} uses {}, which the route_scheduler (#288) runs and the chain runner does not; \
                 nothing was started (busfactory route plan {} --dry-run shows the plan)",
                self.name,
                uses.join(", "),
                self.name
            )
        })
    }
}

impl Stop {
    /// Whether `stops.<name>.summary` can mean this stop: `name` is its id or its driver.
    fn answers_to(&self, name: &str) -> bool {
        self.driver.as_str() == name || self.id.as_ref().is_some_and(|id| id.as_str() == name)
    }
}

/// What `validate` found. `ok` is true when there are no errors; warnings never change it.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize)]
pub struct Validation {
    pub ok: bool,
    pub errors: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

/// One finding: the 1-based stop it is about (`None` for the file as a whole), the key in that
/// stop when there is one, and the sentence for the author.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Problem {
    pub stop: Option<usize>,
    pub field: Option<String>,
    pub message: String,
}

/// The shapes the lead's transcript uses for its own markers (09 section 6); a prompt that
/// contains one can be mistaken for the real thing when it comes back in a summary.
const MARKERS: [&str; 6] = [
    "[hint]",
    "[shift ",
    "[mcp ",
    "[hook ",
    "[web ",
    "[instructor]",
];

/// Everything `parse` rejects, plus the drivers that `roster` does not have, and the warnings:
/// a gate (it runs a shell command, so the text is quoted), a summary no later stop reads, stops
/// that look parallel but run one after another, a
/// prompt with the shape of a busfactory marker, and an `on_fail` that will not do what it looks like.
/// The same function backs `busfactory route validate` and the MCP tools.
pub fn validate(text: &str, stem: &str, roster: &[DriverName]) -> Validation {
    let mut out = Validation::default();
    let mut error = |stop: Option<usize>, field: Option<&str>, message: String| {
        out.errors.push(Problem {
            stop,
            field: field.map(str::to_owned),
            message,
        });
    };
    let mut parsed = None;
    match Route::parse(stem, text) {
        Ok(wf) => parsed = Some(wf),
        Err(RouteError::Stop { stop, why }) => error(Some(stop), None, why),
        Err(e) => error(None, None, e.to_string()),
    }
    // `parse` stops at the first bad stop; the roster and the warnings look at every stop that
    // reads as TOML, so one pass shows the author everything.
    let Ok(file) = toml::from_str::<File>(text) else {
        out.ok = out.errors.is_empty();
        return out;
    };
    let mut warn = Vec::new();
    // Stops whose summary nothing reads (#496): reported once, after the loop.
    let mut unread = Vec::new();
    for (i, raw) in file.stops.iter().enumerate() {
        let n = i + 1;
        let mut note = |field: Option<&str>, message: String| {
            warn.push(Problem {
                stop: Some(n),
                field: field.map(str::to_owned),
                message,
            });
        };
        if DriverName::new(&raw.driver).is_ok_and(|a| !roster.contains(&a)) {
            out.errors.push(Problem {
                stop: Some(n),
                field: Some("driver".into()),
                message: format!("no driver named `{}` in the roster", raw.driver),
            });
        }
        if let Some(gate) = raw.gate.as_ref().filter(|g| !g.trim().is_empty()) {
            note(
                Some("gate"),
                format!("runs a shell command after this stop: {gate}"),
            );
        }
        let info = jev::runtime_info(raw.runtime);
        if raw.runtime == Runtime::Attached {
            if raw.model.is_some() {
                out.errors.push(Problem {
                    stop: Some(n),
                    field: Some("model".into()),
                    message: "an attached stop runs on whatever model the other session uses, so model does not apply".into(),
                });
            }
            if raw.isolation != StopIsolation::None {
                out.errors.push(Problem {
                    stop: Some(n),
                    field: Some("isolation".into()),
                    message: "an attached stop runs in the other session, which busfactory does not put in a worktree, so isolation does not apply".into(),
                });
            }
            note(
                Some("runtime"),
                "an attached stop runs in the attached session under its own permissions, so the driver's tools and [approvals] do not bound it; \
                 it needs a session started with --control-attach and the keyboard's /attach accept"
                    .into(),
            );
        } else if info.status != "available" {
            note(
                Some("runtime"),
                format!(
                    "runtime {} is {}: the #281 spike proved it and #285 decides on it, so this stop plans \
                     (busfactory route plan --dry-run) and does not run yet",
                    info.id, info.status
                ),
            );
        }
        // The last stop's summary is the route's result, so nobody else has to read it.
        let read = |j: usize| {
            let mut keys = Vec::new();
            let _ = scan(&file.stops[j].prompt, |_, key| keys.extend(key));
            let by_id = raw.id.as_ref().map(|id| format!("stops.{id}.summary"));
            let named = format!("stops.{}.summary", raw.driver);
            // A stop of the same name in between hides this one from `stops.<driver>.summary`. Nothing
            // hides an id: `parse` keeps it apart from every other id and driver.
            let hidden = file.stops[i + 1..j].iter().any(|s| s.driver == raw.driver);
            keys.iter().any(|k| {
                (j == i + 1 && *k == "prev.summary")
                    || by_id.as_deref() == Some(*k)
                    || (*k == named && !hidden)
            })
        };
        let is_read = match &parsed {
            // With connections the order of the file is not the order of the journey, so ask the same
            // resolver the compiler does which stop each read means.
            Some(wf) if !wf.connections.is_empty() => (0..wf.stops.len()).any(|j| {
                reads(&wf.stops[j].prompt)
                    .iter()
                    .any(|k| wf.source(j, k) == Some(i))
            }),
            _ => (i + 1..file.stops.len()).any(read),
        };
        if n < file.stops.len() && raw.output != Output::None && !is_read {
            unread.push(n);
            note(
                None,
                format!(
                    "nothing after this stop reads its summary ({{{{prev.summary}}}} or {{{{stops.{}.summary}}}})",
                    raw.id.as_deref().unwrap_or(&raw.driver)
                ),
            );
        }
        for m in MARKERS.iter().filter(|m| raw.prompt.contains(**m)) {
            note(
                Some("prompt"),
                format!(
                    "the prompt contains `{}`, which has the shape of a busfactory marker",
                    m.trim_end()
                ),
            );
        }
        if raw.on_fail.is_some() {
            if n < file.stops.len() {
                note(
                    Some("on_fail"),
                    "on_fail is set on a stop that is not the last one".into(),
                );
            }
            if i > 0 && file.stops[i - 1].gate.is_some() {
                note(
                    Some("on_fail"),
                    "on_fail is set and the stop before it has a gate, so a retry runs that gate again".into(),
                );
            }
        }
    }
    // Several unread stops are one entry that lists them, so a fan-out does not bury the rest.
    if unread.len() > 1 {
        let is_unread =
            |p: &Problem| p.field.is_none() && p.stop.is_some_and(|s| unread.contains(&s));
        let at = warn.iter().position(is_unread).unwrap_or(0);
        warn.retain(|p| !is_unread(p));
        let list: Vec<String> = unread.iter().map(usize::to_string).collect();
        warn.insert(
            at,
            Problem {
                stop: Some(unread[0]),
                field: None,
                message: format!(
                    "nothing after stops {} reads their summary ({{{{prev.summary}}}} or {{{{stops.<key>.summary}}}}); \
                     set output = \"none\" on a stop that ends a branch on purpose",
                    list.join(", ")
                ),
            },
        );
    }
    // Stops that were meant to run side by side and will not (#515). Without connections the file is a
    // chain: `parent` only records who launched a stop.
    if let Some(wf) = parsed {
        // Native subagents run inside their parent's process, so they are not in the line.
        let scheduled: Vec<usize> = (0..wf.stops.len()).filter(|&i| !wf.native(i)).collect();
        let routed = !wf.connections.is_empty();
        let mut children: BTreeMap<&str, usize> = BTreeMap::new();
        if !routed {
            for p in scheduled
                .iter()
                .filter_map(|&i| wf.stops[i].parent.as_deref())
            {
                *children.entry(p).or_default() += 1;
            }
        }
        children.retain(|_, n| *n >= 3);
        // The connections form one line when every stop is on a level of its own.
        let line = !routed || {
            let dag = graph::Dag::of(&wf);
            let mut level = vec![0; wf.stops.len()];
            for &i in &dag.order {
                for &t in &dag.next[i] {
                    level[t] = level[t].max(level[i] + 1);
                }
            }
            let levels: BTreeSet<usize> = scheduled.iter().map(|&i| level[i]).collect();
            levels.len() == scheduled.len()
        };
        let max_parallel = wf.limits.and_then(|l| l.max_parallel).unwrap_or(1);
        let message = if !children.is_empty() {
            let who: Vec<String> = children
                .iter()
                .map(|(p, n)| format!("{n} stops have parent `{p}`"))
                .collect();
            let limit = if max_parallel > 1 {
                format!(" (limits.max_parallel = {max_parallel} changes nothing)")
            } else {
                String::new()
            };
            let from = match children.keys().collect::<Vec<_>>()[..] {
                [p] => format!("`{p}`"),
                _ => "the parent".to_owned(),
            };
            Some(format!(
                "{} and there is no [[connection]], so they run one after another in file order{limit}: parent only records who launched a stop. \
                 To run them side by side, add a [[connection]] from {from} to each of them and set [limits] max_parallel above 1",
                who.join(", ")
            ))
        } else if max_parallel > 1 && line {
            let why = if routed {
                "the [[connection]]s form a single line"
            } else {
                "there is no [[connection]]"
            };
            Some(format!(
                "limits.max_parallel = {max_parallel}, but {why}, so the stops run one after another; \
                 add a [[connection]] from one stop to each stop that should run beside the others"
            ))
        } else {
            None
        };
        if let Some(message) = message {
            warn.push(Problem {
                stop: None,
                field: None,
                message,
            });
        }
    }
    // What `route_create` and `route_update` take (#497): the CLI runs a bigger one, so say so.
    if file.stops.len() > MAX_STOPS {
        warn.push(Problem {
            stop: None,
            field: None,
            message: format!(
                "{} stops: route_create and route_update accept at most {MAX_STOPS} unless busfactory mcp was started with a higher --max-route-stops (busfactory runs it either way)",
                file.stops.len()
            ),
        });
    }
    if text.len() > MAX_BYTES {
        warn.push(Problem {
            stop: None,
            field: None,
            message: format!(
                "{} bytes: route_create and route_update accept at most {MAX_BYTES} bytes (64 KiB), whatever --max-route-stops says",
                text.len()
            ),
        });
    }
    out.ok = out.errors.is_empty();
    out.errors.sort_by_key(|p| p.stop);
    out.warnings = warn;
    out
}

/// Whether `text` validates, and the line that says so under a shown or drafted route:
/// `valid, 3 stops, 1 warning` or `2 errors, 0 warnings`.
pub fn summarise(text: &str, stem: &str, roster: &[DriverName]) -> (bool, String) {
    let found = validate(text, stem, roster);
    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    if found.ok {
        let stops = Route::parse(stem, text).map_or(0, |w| w.stops.len());
        (
            true,
            format!(
                "valid, {}, {}",
                plural(stops, "stop"),
                plural(found.warnings.len(), "warning")
            ),
        )
    } else {
        (
            false,
            format!(
                "{}, {}",
                plural(found.errors.len(), "error"),
                plural(found.warnings.len(), "warning")
            ),
        )
    }
}

/// The one line the permission modal shows for a route write by the author: `create review
/// (project), 4 stops, no gate` or `update review, revision ab12cd34...`. `None` for any other
/// tool, and for a call whose arguments are not what the server takes (it will say so itself).
pub fn write_summary(tool: &str, input: &serde_json::Value) -> Option<String> {
    let text = |k: &str| input.get(k).and_then(serde_json::Value::as_str);
    match crate::mcp::write_tool(tool)?.id {
        ToolId::RouteCreate => {
            let (name, scope, toml) = (text("name")?, text("scope")?, text("toml")?);
            let stops = Route::parse(name, toml).map_or_else(
                |_| "an unreadable draft".to_owned(),
                |w| {
                    let gates = w.stops.iter().filter(|s| s.gate.is_some()).count();
                    let gate = if gates == 0 {
                        "no gate".to_owned()
                    } else {
                        format!("{gates} gate(s)")
                    };
                    format!(
                        "{} stop{}, {gate}",
                        w.stops.len(),
                        if w.stops.len() == 1 { "" } else { "s" }
                    )
                },
            );
            Some(format!("create {name} ({scope}), {stops}"))
        }
        ToolId::RouteUpdate => {
            let (name, revision) = (text("name")?, text("expected_revision")?);
            Some(format!(
                "update {name}, revision {}...",
                revision.chars().take(8).collect::<String>()
            ))
        }
        _ => None,
    }
}

/// Where routes are looked for, project first: `<project>/.busfactory/routes` and then
/// `<config>/routes`. A name in the project hides the same name in the user's directory.
pub fn dirs(project: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    std::iter::once(crate::persist::paths::project_dir(project).join("routes"))
        .chain(config.map(|c| c.join("routes")))
        .collect()
}

/// Largest route file a remote author may write, and the most any file in a bundle may be.
pub const MAX_BYTES: usize = 64 * 1024;

/// Most stops in a route a remote author writes or a bundle carries.
pub const MAX_STOPS: usize = 32;

/// One route as `list` found it: where it came from and what reading it gave.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    /// `project` or `user`.
    pub scope: &'static str,
    /// The loose `.toml` file, or the bundle the route is in.
    pub path: PathBuf,
    /// The bundle's file name (`kit.busfactory`) when the route came from one.
    pub bundle: Option<String>,
    /// The file's exact text, when it could be read.
    pub text: Option<String>,
    pub parsed: Result<Route, RouteError>,
}

impl Found {
    /// Where it came from, for a person: `project`, `user`, or `project bundle kit.busfactory`.
    pub fn source(&self) -> String {
        match &self.bundle {
            None => self.scope.to_owned(),
            Some(b) => format!("{} bundle {b}", self.scope),
        }
    }

    /// The route, if it may run. A route from a bundle with a `gate` is listed but does not
    /// run: the gate is a shell command from someone else, and it runs only once the user has
    /// trusted it by installing the bundle with `--allow gates`.
    pub fn runnable(&self) -> Result<&Route, String> {
        let w = self.trusted()?;
        // A plan-only route (#283) is refused here too, so every journey path that asks for a runnable
        // route refuses it before a stop starts.
        match w.plan_only() {
            Some(why) => Err(why),
            None => Ok(w),
        }
    }

    /// Which runner starts this route, `chain` or `route scheduler`, or why neither can (#480). The one
    /// answer the CLI and MCP lists and the MCP run tools give instead of "not runnable".
    pub fn runner(&self) -> Result<&'static str, String> {
        let w = self.trusted()?;
        if let Some(why) = host::unhosted(w) {
            return Err(why);
        }
        Ok(if w.plan_only().is_some() {
            "route_scheduler"
        } else {
            "chain"
        })
    }

    /// The route, if it parsed and its gates may run here. What the scheduled path (#427) asks
    /// for: it runs what the chain runner calls plan-only.
    pub fn trusted(&self) -> Result<&Route, String> {
        let w = self
            .parsed
            .as_ref()
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        if let Some(b) = &self.bundle {
            if let Some(i) = w.stops.iter().position(|s| s.gate.is_some()) {
                return Err(format!(
                    "{} comes from the bundle {b} and stop {} has a gate, a shell command that runs as you; \
                     it does not run from a bundle until you trust it: busfactory route install {} --allow gates",
                    self.name,
                    i + 1,
                    self.path.display()
                ));
            }
        }
        Ok(w)
    }
}

/// The scope of `dirs[i]`: the first directory is the project's.
fn scope_of(i: usize) -> &'static str {
    if i == 0 {
        "project"
    } else {
        "user"
    }
}

/// Every route of one directory: the loose `*.toml` files, then the routes of each
/// `*.busfactory` bundle in file name order. A loose file hides a bundled route of the same name, and
/// an earlier bundle a later one. A bundle that is refused is one entry named after its file
/// (`kit.busfactory`, which no route name can be) with the reason, and none of its routes.
pub fn list_in(dir: &Path, scope: &'static str) -> Vec<Found> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    paths.sort();
    let mut out: Vec<Found> = Vec::new();
    for path in paths
        .iter()
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
    {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        // Opened without blocking and capped, so a fifo, a device or a huge file is a row that
        // says so rather than a hang.
        // 1 MiB, the MCP read tools' cap.
        let text = crate::persist::fs::read_regular(path, 1024 * 1024)
            .map_err(|e| e.to_string())
            .and_then(|b| String::from_utf8(b).map_err(|_| "not UTF-8 text".to_owned()));
        let parsed = match &text {
            Ok(t) => Route::parse(stem, t),
            Err(e) => Err(RouteError::File(e.clone())),
        };
        out.push(Found {
            name: stem.to_owned(),
            scope,
            path: path.clone(),
            bundle: None,
            text: text.ok(),
            parsed,
        });
    }
    let redactor = bundle_redactor();
    let mut bundles = 0;
    for path in paths
        .iter()
        .filter(|p| p.extension().is_some_and(|x| x == bundle::EXTENSION))
    {
        let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        // A hidden file is not a bundle (a bare `.busfactory` is the project directory's name).
        if path
            .file_stem()
            .is_none_or(|s| s.is_empty() || s.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        bundles += 1;
        if bundles > bundle::MAX_BUNDLES_PER_DIR {
            out.push(Found {
                name: file.to_owned(),
                scope,
                path: path.clone(),
                bundle: Some(file.to_owned()),
                text: None,
                parsed: Err(RouteError::Bundle(format!(
                    "not read: there are more than {} bundles in this directory",
                    bundle::MAX_BUNDLES_PER_DIR
                ))),
            });
            continue;
        }
        match bundle::read_file(path, redactor) {
            Ok(b) => {
                for (name, text) in b.routes {
                    if out.iter().any(|f| f.name == name) {
                        continue;
                    }
                    out.push(Found {
                        parsed: Route::parse(&name, &text),
                        name,
                        scope,
                        path: path.clone(),
                        bundle: Some(file.to_owned()),
                        text: Some(text),
                    });
                }
            }
            Err(e) => out.push(Found {
                name: file.to_owned(),
                scope,
                path: path.clone(),
                bundle: Some(file.to_owned()),
                text: None,
                parsed: Err(RouteError::Bundle(e.to_string())),
            }),
        }
    }
    out
}

/// The redactor a listing checks bundles with: the built-in patterns. A session's registered
/// keys are checked again when the bundle is installed, with the session's own redactor.
fn bundle_redactor() -> &'static crate::Redactor {
    static R: std::sync::OnceLock<crate::Redactor> = std::sync::OnceLock::new();
    R.get_or_init(crate::Redactor::new)
}

/// Every route in `dirs` (loose files and bundles), by name; the first directory to have a
/// name wins, so the project's hides the user's. Read again on every call, so a file copied in
/// shows up the next time anything lists.
pub fn list(dirs: &[PathBuf]) -> Vec<Found> {
    let mut by_name: BTreeMap<String, Found> = BTreeMap::new();
    for (i, dir) in dirs.iter().enumerate() {
        for found in list_in(dir, scope_of(i)) {
            by_name.entry(found.name.clone()).or_insert(found);
        }
    }
    by_name.into_values().collect()
}

/// The route called `name`, if it may run (`Found::runnable`). `Err` is what to tell the user.
pub fn load(dirs: &[PathBuf], name: &str) -> Result<Route, String> {
    runnable_in(list(dirs), name)
}

pub fn runnable_in(listed: Vec<Found>, name: &str) -> Result<Route, String> {
    match listed.into_iter().find(|f| f.name == name) {
        None => Err(format!("no route named {name} (busfactory route list)")),
        Some(found) => found
            .runnable()
            .cloned()
            .map_err(|why| match found.runner() {
                // The route scheduler can start it, only not from here (#499).
                Ok(_) => format!("{why}; run it with busfactory route run {name} <input>"),
                Err(_) => why,
            }),
    }
}

/// `^[a-z0-9][a-z0-9_-]{0,63}$`. A name is the file stem, so this is also what keeps a path
/// separator, a dot, `~` and a leading dash out of a path (and out of the `busfactory run` command
/// line). `save` and the MCP write tools both check it.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The first line of a file `save` writes.
pub const SCHEMA_LINE: &str = "# schema: busfactory://schema/route v1";

/// The start of the second line, which `save` ends with an RFC 3339 time. The MCP write tools
/// write `# written through busfactory mcp, ` and `save` takes either off a draft before adding its own.
pub const PROVENANCE: &str = "# written through busfactory, ";

/// One row of `/route list`: what a person needs to pick a route.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteRow {
    pub name: String,
    /// `project` or `user`.
    pub scope: String,
    pub description: String,
    /// The driver of each stop, in order. Empty for a file that does not parse.
    pub drivers: Vec<String>,
    /// Why the file does not parse, or why neither runner can start it (a gate in a bundle).
    pub error: Option<String>,
    /// `chain` or `route scheduler` (#499), the runner that starts it; `None` when there is an `error`.
    pub runner: Option<String>,
    /// The bundle's file name when it came from one.
    pub bundle: Option<String>,
    /// Every stop has `runtime = "attached"` (#529), so no lead or account is needed to start it.
    pub all_attached: bool,
    /// Every stop is live or attached (#800): the interactive session starts it without a lead.
    pub without_lead: bool,
}

/// The rows of `dirs` (as `list` finds them); the first directory is the project's. Text from a
/// file goes through `strip_ansi`, since the dashboard draws it.
pub fn rows(dirs: &[PathBuf]) -> Vec<RouteRow> {
    list(dirs)
        .into_iter()
        .map(|found| {
            let all_attached = found.parsed.as_ref().is_ok_and(|w| {
                !w.stops.is_empty() && w.stops.iter().all(|s| s.runtime == Runtime::Attached)
            });
            let without_lead = found.parsed.as_ref().is_ok_and(Route::runs_without_lead);
            let (description, drivers, error, runner) = match &found.parsed {
                Ok(w) => {
                    let (runner, error) = match found.runner() {
                        Ok(r) => (Some(r.to_owned()), None),
                        Err(e) => (None, Some(crate::text::strip_ansi(&e).into_owned())),
                    };
                    (
                        crate::text::strip_ansi(&w.description).into_owned(),
                        w.stops.iter().map(|s| s.driver.to_string()).collect(),
                        error,
                        runner,
                    )
                }
                Err(e) => (
                    String::new(),
                    Vec::new(),
                    Some(crate::text::strip_ansi(&e.to_string()).into_owned()),
                    None,
                ),
            };
            RouteRow {
                name: found.name,
                scope: found.scope.into(),
                description,
                drivers,
                error,
                runner,
                bundle: found.bundle,
                all_attached,
                without_lead,
            }
        })
        .collect()
}

/// Why `save` wrote nothing.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SaveError {
    #[error("`{0}` is not a route name: lowercase letters, digits, - and _, starting with a letter or digit, 64 at most")]
    Name(String),
    #[error("the draft does not validate")]
    Invalid(Vec<Problem>),
    #[error("{} exists, save it again with --force to replace it", .0.display())]
    Exists(PathBuf),
    #[error("{0} changed on disk since it was opened: open it again, then save")]
    Changed(String),
    #[error("{0}")]
    Io(String),
}

/// Writes `text` as route `name` into the project's routes directory, or the user's with
/// `user`. Nothing touches the disk until the name and the draft have passed, and the path is the
/// directory plus the validated name, never the argument. The file starts with `SCHEMA_LINE` and
/// a `PROVENANCE` line made from `at` (a header the draft already had is replaced, not doubled),
/// and is written atomically with mode 0600. An existing file is only replaced with `force`.
pub fn save(
    dirs: &[PathBuf],
    user: bool,
    name: &str,
    text: &str,
    force: bool,
    roster: &[DriverName],
    at: SystemTime,
) -> Result<PathBuf, SaveError> {
    if !valid_name(name) {
        return Err(SaveError::Name(name.to_owned()));
    }
    let found = validate(text, name, roster);
    if !found.ok {
        return Err(SaveError::Invalid(found.errors));
    }
    let dir = dirs
        .get(usize::from(user))
        .ok_or_else(|| SaveError::Io("there is no user directory for routes".into()))?;
    let path = dir.join(format!("{name}.toml"));
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(SaveError::Io(format!("{}: {e}", path.display()))),
        Ok(md) if md.file_type().is_symlink() || !md.is_file() => {
            return Err(SaveError::Io(format!(
                "{} is not a plain file, refusing to write through it",
                path.display()
            )))
        }
        Ok(_) if !force => return Err(SaveError::Exists(path)),
        Ok(_) => {}
    }
    create_private_dir(dir).map_err(|e| SaveError::Io(format!("{}: {e}", dir.display())))?;
    let body: Vec<&str> = text
        .lines()
        .skip_while(|l| {
            l.starts_with("# schema: ") || l.starts_with("# written through busfactory")
        })
        .collect();
    let bytes = format!(
        "{SCHEMA_LINE}\n{PROVENANCE}{}\n{}\n",
        rfc3339(at),
        body.join("\n")
    );
    write_atomic(&path, bytes).map_err(|e| SaveError::Io(format!("{}: {e}", path.display())))?;
    Ok(path)
}

/// `/route <name> <input>` or, for a name in `known`, `/<name> <input>`: the name and the
/// input. `None` for anything else, so an ordinary message (or a path) is left alone.
pub fn parse_slash<'a>(text: &'a str, known: &[String]) -> Option<(&'a str, &'a str)> {
    let body = text.trim_start().strip_prefix('/')?;
    let (word, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
    if word == "route" {
        let rest = rest.trim_start();
        let (name, input) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        return (!name.is_empty()).then_some((name, input.trim()));
    }
    known
        .iter()
        .any(|k| k == word)
        .then_some((word, rest.trim()))
}

/// What the templates of one stop can see.
struct Scope<'a> {
    input: &'a str,
    prev: Option<&'a str>,
    stops: &'a BTreeMap<String, String>,
}

fn render(template: &str, scope: &Scope<'_>) -> String {
    let mut out = String::new();
    // The template was checked when it was parsed, so every key resolves.
    let _ = scan(template, |text, key| {
        out.push_str(text);
        match key.and_then(var) {
            Some(Var::Input) => out.push_str(scope.input),
            Some(Var::Prev) => out.push_str(scope.prev.unwrap_or_default()),
            Some(Var::Stop(a)) => out.push_str(scope.stops.get(&a).map_or("", String::as_str)),
            None => {}
        }
    });
    out
}

/// What the prompt of one stop reads, in the order it names them and each once: `input`,
/// `prev.summary` or `stops.<driver>.summary`. Both MCP's `route_explain` and `route_dry_run`
/// need the template syntax and only this module may know it.
pub fn reads(prompt: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let _ = scan(prompt, |_, key| {
        if let Some(k) = key.filter(|k| var(k).is_some()) {
            if !keys.iter().any(|seen| seen == k) {
                keys.push(k.to_owned());
            }
        }
    });
    keys
}

/// Every prompt of `wf` rendered for `input`, with `<summary of stop N (driver)>` where a later
/// stop would read an earlier one's summary. Nothing runs.
pub fn preview(wf: &Route, input: &str) -> Vec<String> {
    let placeholder = |i: usize| format!("<summary of stop {} ({})>", i + 1, wf.stops[i].driver);
    if wf.connections.is_empty() && !(0..wf.stops.len()).any(|i| wf.native(i)) {
        // A plain chain: one pass, as it always was.
        let mut stops: BTreeMap<String, String> = BTreeMap::new();
        let mut prev: Option<String> = None;
        let mut out = Vec::new();
        for (i, stop) in wf.stops.iter().enumerate() {
            out.push(render(
                &stop.prompt,
                &Scope {
                    input,
                    prev: prev.as_deref(),
                    stops: &stops,
                },
            ));
            stops.insert(stop.driver.to_string(), placeholder(i));
            if let Some(id) = &stop.id {
                stops.insert(id.to_string(), placeholder(i));
            }
            prev = Some(placeholder(i));
        }
        return out;
    }
    // Connections or native stops: each read goes to the stop `source` says it means.
    (0..wf.stops.len())
        .map(|i| {
            let prompt = &wf.stops[i].prompt;
            let prev = wf.source(i, "prev.summary").map(placeholder);
            let stops: BTreeMap<String, String> = reads(prompt)
                .into_iter()
                .filter_map(|key| match var(&key)? {
                    Var::Stop(name) => Some((name, placeholder(wf.source(i, &key)?))),
                    _ => None,
                })
                .collect();
            render(
                prompt,
                &Scope {
                    input,
                    prev: prev.as_deref(),
                    stops: &stops,
                },
            )
        })
        .collect()
}

/// What a finished stop handed back.
#[derive(Clone, PartialEq, Debug)]
pub struct StopOutcome {
    pub status: ShiftStatus,
    pub summary: String,
    /// What the lead is shown: the summary under its wrapper (01 section 5.3).
    pub wrapped: String,
    /// Why a journey that did not complete stopped.
    pub error: Option<String>,
    pub cost_usd: Option<f64>,
}

/// Why a stop could not be run at all.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HostError {
    /// The journey could not be started (a limit, a driver that is gone). A failure like any other.
    Failed(String),
    /// The chain ends here without a retry: the stop moved to the background.
    Stop(String),
    /// The lead's call was cancelled.
    Cancelled,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GateVerdict {
    Pass,
    Block(String),
}

/// What a gate is told, besides the route's own words.
pub struct GateCall<'a> {
    pub route: &'a str,
    pub stop: usize,
    pub driver: &'a DriverName,
    pub input: &'a str,
    pub outcome: &'a StopOutcome,
}

#[async_trait::async_trait]
pub trait StopHost: Send + Sync {
    /// Runs `driver` in the foreground under the lead and waits for its result. `model` is the
    /// stop's override of the driver's own.
    async fn run(
        &self,
        driver: &DriverName,
        model: Option<&str>,
        prompt: String,
    ) -> Result<StopOutcome, HostError>;
    /// Hands a stop with `runtime = "attached"` to the attached driver session and waits for how it
    /// ends (#353). A host with no such session refuses.
    /// `attach_to` is the stop's pattern over session names (or `model:<name>`).
    async fn run_attached(
        &self,
        _driver: &DriverName,
        _key: &str,
        _attach_to: Option<&str>,
        _prompt: String,
    ) -> Result<StopOutcome, HostError> {
        Err(HostError::Failed("no attached session".into()))
    }
    /// `run` in a git worktree of its own, for a stop with `isolation = "git_worktree"` (#427).
    async fn run_isolated(
        &self,
        _driver: &DriverName,
        _model: Option<&str>,
        _prompt: String,
    ) -> Result<StopOutcome, HostError> {
        Err(HostError::Failed(
            "this host has no worktree isolation".into(),
        ))
    }
    /// Runs the stop's gate command with hook semantics.
    async fn gate(&self, command: &str, call: &GateCall<'_>) -> Result<GateVerdict, HostError>;
}

/// One shift of one stop, kept for the report.
#[derive(Clone, PartialEq, Debug)]
pub struct Attempt {
    /// 1-based position in the file.
    pub stop: usize,
    pub driver: DriverName,
    pub status: Option<ShiftStatus>,
    pub wrapped: String,
    /// Why this attempt failed (a status, a gate, a shift that could not start).
    pub failure: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ending {
    Completed,
    Stopped { stop: usize, reason: String },
    Cancelled,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Report {
    pub attempts: Vec<Attempt>,
    pub ending: Ending,
}

fn tail(text: &str, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// Walks the chain. A stop fails when its journey does not complete or its gate blocks. A failing stop
/// with `retries` left sends the chain back one stop, so the pair runs again with the reason
/// added to both prompts; one without stops the chain. A cancel ends it at once.
pub async fn execute(wf: &Route, input: &str, host: &dyn StopHost) -> Report {
    let mut attempts = Vec::new();
    let mut summaries: BTreeMap<String, String> = BTreeMap::new();
    let mut used = vec![0u32; wf.stops.len()];
    // Why the last attempt failed, and the stop whose re-shift ends the note.
    let mut note: Option<(String, usize)> = None;
    let mut i = 0;
    while i < wf.stops.len() {
        let stop = &wf.stops[i];
        let prev = i
            .checked_sub(1)
            .and_then(|p| summaries.get(wf.stops[p].driver.as_str()));
        let mut prompt = render(
            &stop.prompt,
            &Scope {
                input,
                prev: prev.map(String::as_str),
                stops: &summaries,
            },
        );
        if let Some((why, _)) = &note {
            prompt.push_str(&format!("\n\nThe previous attempt did not pass: {why}"));
        }
        let mut attempt = Attempt {
            stop: i + 1,
            driver: stop.driver.clone(),
            status: None,
            wrapped: String::new(),
            failure: None,
        };
        let ran = match stop.runtime {
            Runtime::Attached => {
                host.run_attached(&stop.driver, &stop.key, stop.attach_to.as_deref(), prompt)
                    .await
            }
            _ => host.run(&stop.driver, stop.model.as_deref(), prompt).await,
        };
        let mut failure = match ran {
            Err(HostError::Cancelled) => {
                attempt.failure = Some("cancelled".into());
                attempts.push(attempt);
                return Report {
                    attempts,
                    ending: Ending::Cancelled,
                };
            }
            Err(HostError::Stop(reason)) => {
                attempt.failure = Some(reason.clone());
                attempts.push(attempt);
                return Report {
                    attempts,
                    ending: Ending::Stopped {
                        stop: i + 1,
                        reason,
                    },
                };
            }
            Err(HostError::Failed(reason)) => Some(reason),
            Ok(out) => {
                attempt.status = Some(out.status);
                attempt.wrapped.clone_from(&out.wrapped);
                summaries.insert(stop.driver.to_string(), out.summary.clone());
                if let Some(id) = &stop.id {
                    summaries.insert(id.to_string(), out.summary.clone());
                }
                if out.status == ShiftStatus::Cancelled {
                    attempt.failure = Some("cancelled".into());
                    attempts.push(attempt);
                    return Report {
                        attempts,
                        ending: Ending::Cancelled,
                    };
                }
                if out.status != ShiftStatus::Completed {
                    let detail = out
                        .error
                        .as_deref()
                        .unwrap_or(tail(&out.summary, REASON_BYTES));
                    Some(format!(
                        "{} ended {}: {detail}",
                        stop.driver,
                        out.status.as_value()
                    ))
                } else if let Some(command) = &stop.gate {
                    let call = GateCall {
                        route: &wf.name,
                        stop: i + 1,
                        driver: &stop.driver,
                        input,
                        outcome: &out,
                    };
                    match host.gate(command, &call).await {
                        Ok(GateVerdict::Pass) => None,
                        Ok(GateVerdict::Block(reason)) => Some(format!("gate blocked: {reason}")),
                        Err(HostError::Cancelled) => {
                            attempt.failure = Some("cancelled".into());
                            attempts.push(attempt);
                            return Report {
                                attempts,
                                ending: Ending::Cancelled,
                            };
                        }
                        Err(HostError::Stop(reason) | HostError::Failed(reason)) => {
                            Some(format!("gate could not run: {reason}"))
                        }
                    }
                } else {
                    None
                }
            }
        };
        attempt.failure = failure.clone();
        attempts.push(attempt);
        match failure.take() {
            None => {
                // The pair is done once the stop that failed has passed.
                if note.as_ref().is_some_and(|(_, last)| i >= *last) {
                    note = None;
                }
                i += 1;
            }
            Some(reason) if used[i] < stop.retries => {
                used[i] += 1;
                note = Some((tail(&reason, REASON_BYTES).to_owned(), i));
                i = i.saturating_sub(1);
            }
            Some(reason) => {
                return Report {
                    attempts,
                    ending: Ending::Stopped {
                        stop: i + 1,
                        reason,
                    },
                };
            }
        }
    }
    Report {
        attempts,
        ending: Ending::Completed,
    }
}

impl Report {
    /// What the lead reads: one line for the ending, then every attempt's wrapped result.
    pub fn text(&self, wf: &Route) -> String {
        let stops = wf.stops.len();
        let mut out = match &self.ending {
            Ending::Completed => format!("route {}: completed, {stops} stops", wf.name),
            Ending::Cancelled => format!("route {}: cancelled", wf.name),
            Ending::Stopped { stop, reason } => {
                let driver = &wf.stops[stop - 1].driver;
                let left: Vec<&str> = wf.stops[*stop..]
                    .iter()
                    .map(|s| s.driver.as_str())
                    .collect();
                let rest = if left.is_empty() {
                    String::new()
                } else {
                    format!(" Not run: {}.", left.join(", "))
                };
                format!(
                    "route {}: stopped at stop {stop} of {stops} ({driver}): {reason}.{rest}",
                    wf.name
                )
            }
        };
        for a in &self.attempts {
            out.push_str(&format!("\n\n--- stop {} ({})", a.stop, a.driver));
            if let Some(f) = &a.failure {
                out.push_str(&format!(", failed: {f}"));
            }
            out.push_str(" ---\n");
            if a.wrapped.is_empty() {
                out.push_str("(no result)");
            } else {
                out.push_str(&a.wrapped);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const FIX: &str = r#"
name = "fix"
description = "Diagnose, assess risk, fix, verify, commit"

[[stop]]
driver = "sleuth"
prompt = "Diagnose: {{input}}"

[[stop]]
driver = "premortem"
prompt = "Risks of this fix: {{prev.summary}}"
gate = "no_high_risk"

[[stop]]
driver = "kraken"
prompt = "Implement: {{stops.sleuth.summary}}"

[[stop]]
driver = "arbiter"
prompt = "Verify the fix with tests."
on_fail = "retry:2"
"#;

    #[test]
    fn the_example_of_the_spec_parses() {
        let wf = Route::parse("fix", FIX).unwrap();
        assert_eq!(wf.name, "fix");
        assert_eq!(wf.stops.len(), 4);
        assert_eq!(wf.stops[1].gate.as_deref(), Some("no_high_risk"));
        assert_eq!(wf.stops[3].retries, 2);
        assert_eq!(wf.stops[0].retries, 0);
    }

    #[test]
    fn mistakes_are_named_with_the_stop() {
        let bad = |t: &str| Route::parse("x", t).unwrap_err().to_string();
        assert_eq!(bad("name = \"x\""), "a route needs at least one [[stop]]");
        assert!(bad("[[stop]]\ndriver = \"A B\"\nprompt = \"p\"")
            .starts_with("stop 1: invalid driver name"));
        assert!(bad("[[stop]]\ndriver = \"a\"\nprompt = \"{{nope}}\"")
            .contains("unknown template `{{nope}}`"));
        assert!(
            bad("[[stop]]\ndriver = \"a\"\nprompt = \"{{prev.summary}}\"").contains("first stop")
        );
        assert!(
            bad("[[stop]]\ndriver = \"a\"\nprompt = \"{{stops.b.summary}}\"")
                .contains("does not come before")
        );
        assert!(
            bad("[[stop]]\ndriver = \"a\"\nprompt = \"p\"\non_fail = \"retry:9\"")
                .contains("retry:N")
        );
        assert!(
            bad("[[stop]]\ndriver = \"a\"\nprompt = \"p\"\non_fail = \"again\"")
                .contains("retry:N")
        );
        assert!(bad("[[stop]]\ndriver = \"a\"\nprompt = \"{{input\"").contains("never closed"));
        assert!(
            bad("[[stop]]\ndriver = \"a\"\nprompt = \"p\"\nextra = 1").contains("unknown field")
        );
    }

    #[test]
    fn templates_fill_in_input_prev_and_named_stops() {
        let stops = BTreeMap::from([("a".to_owned(), "AAA".to_owned())]);
        let scope = Scope {
            input: "I",
            prev: Some("P"),
            stops: &stops,
        };
        assert_eq!(
            render(
                "{{input}}|{{ prev.summary }}|{{stops.a.summary}}|{{stops.z.summary}}.",
                &scope
            ),
            "I|P|AAA|."
        );
    }

    #[test]
    fn slash_commands_need_a_known_name_or_the_route_word() {
        let known = vec!["fix".to_owned()];
        assert_eq!(
            parse_slash("/fix the login", &known),
            Some(("fix", "the login"))
        );
        assert_eq!(
            parse_slash("/route build add a flag", &known),
            Some(("build", "add a flag"))
        );
        assert_eq!(parse_slash("/fixme please", &known), None);
        assert_eq!(parse_slash("/etc/passwd explain", &known), None);
        assert_eq!(parse_slash("fix it", &known), None);
        assert_eq!(parse_slash("/route", &known), None);
    }

    #[test]
    fn a_saved_file_round_trips_with_its_comment_lines() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().join("project"), dir.path().join("user")];
        let text = EXAMPLES[2].1;
        let roster: Vec<DriverName> = Route::parse("review", text)
            .unwrap()
            .stops
            .iter()
            .map(|s| s.driver.clone())
            .collect();
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let path = save(&dirs, false, "review", text, false, &roster, at).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        let mut lines = saved.lines();
        assert_eq!(lines.next(), Some(SCHEMA_LINE));
        assert_eq!(
            lines.next(),
            Some("# written through busfactory, 2023-11-14T22:13:20.000Z")
        );
        assert_eq!(Route::parse("review", &saved), Route::parse("review", text));
        // Saving what was saved does not stack a second header.
        assert_eq!(
            save(&dirs, false, "review", &saved, false, &roster, at),
            Err(SaveError::Exists(path.clone()))
        );
        save(&dirs, false, "review", &saved, true, &roster, at).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        let scopes: Vec<_> = rows(&dirs).into_iter().map(|r| (r.name, r.scope)).collect();
        assert_eq!(scopes, [("review".to_owned(), "project".to_owned())]);
    }

    #[test]
    fn a_bad_name_or_draft_is_refused_before_the_disk_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().join("project")];
        let at = SystemTime::UNIX_EPOCH;
        let long = "a".repeat(65);
        for name in ["", "../x", "A", "-x", "a.b", long.as_str()] {
            assert_eq!(
                save(&dirs, false, name, EXAMPLES[2].1, true, &[], at),
                Err(SaveError::Name(name.to_owned()))
            );
        }
        assert!(matches!(
            save(&dirs, false, "ok", "nonsense", true, &[], at),
            Err(SaveError::Invalid(_))
        ));
        assert!(!dirs[0].exists());
    }

    #[test]
    fn the_shipped_examples_parse() {
        for (name, text) in EXAMPLES {
            let wf = Route::parse(name, text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(wf.name, name);
        }
    }

    /// A host that answers from a script: (status, summary) per shift, gate answers per call.
    struct Scripted {
        shifts: Mutex<Vec<(ShiftStatus, String)>>,
        gates: Mutex<Vec<GateVerdict>>,
        prompts: Mutex<Vec<(String, String)>>,
    }

    impl Scripted {
        fn new(shifts: Vec<(ShiftStatus, &str)>, gates: Vec<GateVerdict>) -> Self {
            Self {
                shifts: Mutex::new(
                    shifts
                        .into_iter()
                        .rev()
                        .map(|(s, t)| (s, t.to_owned()))
                        .collect(),
                ),
                gates: Mutex::new(gates.into_iter().rev().collect()),
                prompts: Mutex::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl StopHost for Scripted {
        async fn run(
            &self,
            driver: &DriverName,
            _: Option<&str>,
            prompt: String,
        ) -> Result<StopOutcome, HostError> {
            self.prompts
                .lock()
                .unwrap()
                .push((driver.to_string(), prompt));
            let (status, summary) = self
                .shifts
                .lock()
                .unwrap()
                .pop()
                .expect("a scripted journey");
            Ok(StopOutcome {
                wrapped: format!("[{driver}] {summary}"),
                status,
                summary,
                error: None,
                cost_usd: None,
            })
        }

        async fn gate(&self, _: &str, _: &GateCall<'_>) -> Result<GateVerdict, HostError> {
            Ok(self.gates.lock().unwrap().pop().expect("a scripted gate"))
        }
    }

    fn ok(t: &str) -> (ShiftStatus, &str) {
        (ShiftStatus::Completed, t)
    }

    #[tokio::test]
    async fn a_chain_runs_in_order_with_each_stop_seeing_the_ones_before() {
        let wf = Route::parse("fix", FIX).unwrap();
        let host = Scripted::new(
            vec![ok("cause"), ok("low"), ok("patched"), ok("green")],
            vec![GateVerdict::Pass],
        );
        let report = execute(&wf, "login fails", &host).await;
        assert_eq!(report.ending, Ending::Completed);
        let prompts = host.prompts.lock().unwrap().clone();
        assert_eq!(
            prompts,
            [
                ("sleuth".to_owned(), "Diagnose: login fails".to_owned()),
                (
                    "premortem".to_owned(),
                    "Risks of this fix: cause".to_owned()
                ),
                ("kraken".to_owned(), "Implement: cause".to_owned()),
                (
                    "arbiter".to_owned(),
                    "Verify the fix with tests.".to_owned()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_gate_that_blocks_stops_the_chain_and_names_what_was_not_run() {
        let wf = Route::parse("fix", FIX).unwrap();
        let host = Scripted::new(
            vec![ok("cause"), ok("high risk")],
            vec![GateVerdict::Block("high risk".into())],
        );
        let report = execute(&wf, "x", &host).await;
        assert_eq!(report.attempts.len(), 2);
        let Ending::Stopped { stop, reason } = &report.ending else {
            panic!("{:?}", report.ending)
        };
        assert_eq!((*stop, reason.as_str()), (2, "gate blocked: high risk"));
        let text = report.text(&wf);
        assert!(
            text.contains("stopped at stop 2 of 4 (premortem)"),
            "{text}"
        );
        assert!(text.contains("Not run: kraken, arbiter."), "{text}");
    }

    #[tokio::test]
    async fn on_fail_reruns_the_pair_at_most_the_number_of_times_it_says() {
        let wf = Route::parse("fix", FIX).unwrap();
        let failed = (ShiftStatus::Failed, "tests red");
        let host = Scripted::new(
            vec![
                ok("cause"),
                ok("low"),
                ok("p1"),
                failed,
                ok("p2"),
                failed,
                ok("p3"),
                failed,
            ],
            vec![GateVerdict::Pass],
        );
        let report = execute(&wf, "x", &host).await;
        // kraken and arbiter ran three times each: once, and twice again.
        let drivers: Vec<_> = report
            .attempts
            .iter()
            .map(|a| a.driver.to_string())
            .collect();
        assert_eq!(
            drivers.iter().filter(|a| *a == "kraken").count(),
            3,
            "{drivers:?}"
        );
        assert_eq!(
            drivers.iter().filter(|a| *a == "arbiter").count(),
            3,
            "{drivers:?}"
        );
        assert!(
            matches!(report.ending, Ending::Stopped { stop: 4, .. }),
            "{:?}",
            report.ending
        );
        // The re-run was told why.
        let prompts = host.prompts.lock().unwrap().clone();
        assert!(
            prompts[4]
                .1
                .contains("did not pass: arbiter ended failed: tests red"),
            "{prompts:?}"
        );
        assert!(prompts[5].1.contains("did not pass"), "{prompts:?}");
        // The first pass saw no such note.
        assert!(!prompts[2].1.contains("did not pass"));
    }

    #[tokio::test]
    async fn a_retry_that_works_carries_on_to_the_end() {
        let wf = Route::parse("fix", FIX).unwrap();
        let host = Scripted::new(
            vec![
                ok("cause"),
                ok("low"),
                ok("p1"),
                (ShiftStatus::Failed, "red"),
                ok("p2"),
                ok("green"),
            ],
            vec![GateVerdict::Pass],
        );
        let report = execute(&wf, "x", &host).await;
        assert_eq!(report.ending, Ending::Completed);
        assert_eq!(report.attempts.len(), 6);
    }

    #[tokio::test]
    async fn a_stop_without_on_fail_stops_the_chain_when_it_fails() {
        let wf = Route::parse("fix", FIX).unwrap();
        let host = Scripted::new(vec![(ShiftStatus::Partial, "half")], vec![]);
        let report = execute(&wf, "x", &host).await;
        assert!(matches!(report.ending, Ending::Stopped { stop: 1, .. }));
        assert_eq!(report.attempts.len(), 1);
    }

    #[tokio::test]
    async fn a_cancelled_stop_ends_the_chain_with_no_retry() {
        let wf = Route::parse("fix", FIX).unwrap();
        let host = Scripted::new(vec![(ShiftStatus::Cancelled, "")], vec![]);
        assert_eq!(execute(&wf, "x", &host).await.ending, Ending::Cancelled);
    }
}
