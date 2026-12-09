//! Tools added to a running session (#477): a CLI allow pattern such as `bash(tea *)`, granted to
//! named agents or all of them, for this session or saved to the config. The registry is read when
//! a run starts, so the next run sees a change with no restart.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use crate::agent::ToolPattern;
use crate::workflow::Capability;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LiveTool {
    pub pattern: ToolPattern,
    pub description: String,
    /// Empty means every agent.
    pub agents: Vec<String>,
    /// Capabilities a workflow step may `require` that this tool grants, besides what `bash` grants.
    pub grants: Vec<Capability>,
    pub saved: bool,
    /// The MCP client that added it; `None` for the keyboard.
    pub via: Option<String>,
    /// Added at the keyboard, or approved there since. Until then every call asks.
    pub approved: bool,
}

#[derive(Default)]
pub struct LiveTools {
    inner: Mutex<(Vec<LiveTool>, Option<std::path::PathBuf>)>,
}

impl LiveTools {
    /// The registry of this process, which the slash command, the control socket and the run loop share.
    pub fn session() -> &'static Arc<LiveTools> {
        static SESSION: OnceLock<Arc<LiveTools>> = OnceLock::new();
        SESSION.get_or_init(Arc::default)
    }

    /// Reads the saved tools from `file` and saves to it from now on.
    pub fn bind(&self, file: &Path) -> Result<(), String> {
        let _ = (&self.inner, file);
        unimplemented!("J7")
    }

    /// A registry holding what `file` saved.
    pub fn open(file: &Path) -> Result<Self, String> {
        let live = Self::default();
        live.bind(file)?;
        Ok(live)
    }

    /// One request `{action: add|list|remove|allow, ...}`, from the keyboard (`via` None) or an MCP client.
    pub fn apply(&self, request: &Value, via: Option<&str>) -> Result<Value, String> {
        let _ = (request, via);
        unimplemented!("J7")
    }

    /// The text after `/tool`: `add tea`, `list`, `remove tea`, `allow tea`.
    pub fn run_line(&self, args: &str, via: Option<&str>) -> Result<String, String> {
        let _ = (args, via);
        unimplemented!("J7")
    }

    pub fn list(&self) -> Vec<LiveTool> {
        unimplemented!("J7")
    }

    /// Every pattern `agent` gets from the live tools, approved or not.
    pub fn allow_for(&self, agent: &str) -> Vec<ToolPattern> {
        let _ = agent;
        unimplemented!("J7")
    }

    /// The approved patterns: a call they cover skips the prompt, like `[tools] allow`.
    pub fn approved_patterns(&self) -> Vec<ToolPattern> {
        unimplemented!("J7")
    }

    pub fn grants_for(&self, agent: &str) -> Vec<Capability> {
        let _ = agent;
        unimplemented!("J7")
    }

    /// Some subject is matched by a tool nobody approved at the keyboard and by no approved one.
    pub fn holds(&self, subjects: &[String]) -> bool {
        let _ = subjects;
        unimplemented!("J7")
    }

    /// The keyboard allowed the held call for the session: approves the tools that match.
    pub fn approve_matching(&self, subjects: &[String]) -> Vec<String> {
        let _ = subjects;
        unimplemented!("J7")
    }
}
