//! Driver definitions (01 section 1): the types here, `def` parses one file, `discover` walks the
//! scopes, `builtin` holds the compiled-in ten.

pub mod builtin;
pub mod def;
pub mod discover;
pub mod import;
pub mod roster;
pub mod validate;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub use busfactory_provider::{Effort, ModelRef};

use crate::ids::{AccountName, DriverName};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Lead,
    Driver,
    Instructor,
    Navigator,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Lead => "lead",
            Role::Driver => "driver",
            Role::Instructor => "instructor",
            Role::Navigator => "navigator",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "lead" => Role::Lead,
            "driver" => Role::Driver,
            "instructor" => Role::Instructor,
            "navigator" => Role::Navigator,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    #[default]
    None,
    Worktree,
}

impl Isolation {
    pub fn as_str(self) -> &'static str {
        match self {
            Isolation::None => "none",
            Isolation::Worktree => "worktree",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    User,
    Project,
    Local,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryScope::User => "user",
            MemoryScope::Project => "project",
            MemoryScope::Local => "local",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "user" => MemoryScope::User,
            "project" => MemoryScope::Project,
            "local" => MemoryScope::Local,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    DontAsk,
    Bypass,
    Plan,
}

impl PermissionMode {
    /// The name used in definitions and settings.
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "accept_edits",
            PermissionMode::DontAsk => "dont_ask",
            PermissionMode::Bypass => "bypass",
            PermissionMode::Plan => "plan",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverColor {
    Red,
    Blue,
    Green,
    Yellow,
    Purple,
    Orange,
    Pink,
    Cyan,
}

/// `bash(git *)`: a tool name and an optional glob over its main argument.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ToolPattern {
    pub tool: SmolStr,
    pub spec: Option<SmolStr>,
}

impl std::fmt::Display for ToolPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.spec {
            Some(spec) => write!(f, "{}({spec})", self.tool),
            None => f.write_str(&self.tool),
        }
    }
}

/// The inverse of `Display`: `bash(git *)` or `read`. Fails on an empty tool or a missing `)`.
impl std::str::FromStr for ToolPattern {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (tool, spec) = match s.split_once('(') {
            Some((t, rest)) => (t.trim(), Some(rest.strip_suffix(')').ok_or(())?.trim())),
            None => (s.trim(), None),
        };
        if tool.is_empty() || tool.contains(')') {
            return Err(());
        }
        Ok(ToolPattern {
            tool: tool.to_ascii_lowercase().into(),
            spec: spec.filter(|s| !s.is_empty()).map(SmolStr::from),
        })
    }
}

/// What a reload changed, one phrase each: `added x`, `changed y`, `removed z`.
pub fn reload_summary(old: &[DriverDef], new: &[DriverDef]) -> Vec<String> {
    let find =
        |defs: &[DriverDef], name: &DriverName| defs.iter().find(|d| d.name == *name).cloned();
    let mut out = Vec::new();
    for d in new {
        match find(old, &d.name) {
            None => out.push(format!("added {}", d.name)),
            Some(was) if was != *d => out.push(format!("changed {}", d.name)),
            Some(_) => {}
        }
    }
    out.extend(
        old.iter()
            .filter(|d| find(new, &d.name).is_none())
            .map(|d| format!("removed {}", d.name)),
    );
    out
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct ToolPolicy {
    /// `None` means every tool available for the role.
    pub allow: Option<Vec<ToolPattern>>,
    pub deny: Vec<ToolPattern>,
}

/// How a hook decides (01 section 6): a shell command, a model call, or a POST.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    #[default]
    Command,
    Prompt,
    Http,
}

impl HookKind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "command" => HookKind::Command,
            "prompt" => HookKind::Prompt,
            "http" => HookKind::Http,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct HookSpec {
    pub matcher: Option<String>,
    /// The command line, the prompt or the URL, by `kind`.
    pub command: String,
    pub timeout_secs: Option<u32>,
    #[serde(default)]
    pub kind: HookKind,
}

/// Lifecycle hooks scoped to one driver, keyed by event name (01 section 6).
pub type HookSet = BTreeMap<SmolStr, Vec<HookSpec>>;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct CheckpointSpec {
    pub name: SmolStr,
    pub on: Option<SmolStr>,
    pub matcher: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct NavigatorSpec {
    pub threshold: f32,
    pub questions: Vec<SmolStr>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Scope {
    Cli,
    Project,
    User,
    Extra(PathBuf),
    Builtin,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DefSource {
    pub path: Option<PathBuf>,
    pub scope: Scope,
}

/// What "done" means for a driver (01 section 1.1): `goal`, `done_when`, `output_schema`.
/// They are read and written together, so they live in one field.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct DoneSpec {
    /// What the shift is for, in a sentence. Shown to the model with the retry reason.
    pub goal: Option<String>,
    /// A shell command run at each stop, in the shift's own tree: exit 0 passes, anything else fails
    /// the check (exit 2 with stderr as the reason, the `subagent_stop` contract).
    pub done_when: Option<String>,
    /// How many times a failed check may send the shift round again; 3 when unset.
    pub done_retries: Option<u32>,
    /// A JSON Schema (the subset in `run::done`) the final message has to satisfy.
    pub output_schema: Option<serde_json::Value>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct DriverDef {
    pub name: DriverName,
    pub description: String,
    pub role: Role,
    pub tools: ToolPolicy,
    pub model: ModelRef,
    pub account: Option<AccountName>,
    pub permission_mode: PermissionMode,
    pub max_turns: Option<u32>,
    pub max_tokens_total: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub effort: Option<Effort>,
    pub skills: Vec<String>,
    pub hooks: HookSet,
    pub memory: Option<MemoryScope>,
    pub background: bool,
    pub isolation: Isolation,
    pub omit_project_rules: bool,
    pub color: Option<DriverColor>,
    pub checkpoints: Vec<CheckpointSpec>,
    pub navigator: Option<NavigatorSpec>,
    pub initial_prompt: Option<String>,
    pub auto_compact_at: Option<u32>,
    /// The accounts to fall back to, replacing the account's own list; `Some([])` stays put.
    pub fallback: Option<Vec<AccountName>>,
    #[serde(default)]
    pub done: DoneSpec,
    pub system_prompt: String,
    pub source: DefSource,
}
