use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::watch::{CliEnd, CliEvent, CliState};

pub const PROMPT_MAX: usize = 64 * 1024;
pub const SUMMARY_MAX: usize = 24 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    DontAsk,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveCap {
    DepotRead,
    DepotSubmit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionStart {
    New(Uuid),
    Resume(Uuid),
}

#[derive(Clone, PartialEq, Debug)]
pub struct CliLaunch {
    pub cli: Uuid,
    pub session: SessionStart,
    pub exe: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub tools: Option<Vec<String>>,
    pub denied_tools: Vec<String>,
    pub instructions: String,
    pub mcp_config: PathBuf,
    pub allowed_tools: Vec<String>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Screen {
    pub revision: u64,
    pub lines: Vec<String>,
    pub cursor: Option<(u16, u16)>,
}

#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub enum CliError {
    #[error("the CLI was not started: {0}")]
    Refused(String),
    #[error("nothing was typed: the CLI is not idle")]
    NotIdle(CliState),
    #[error("nothing was typed: the prompt is empty")]
    EmptyPrompt,
    #[error("nothing was typed: the prompt is {0} bytes and the limit is {PROMPT_MAX}")]
    PromptTooLong(usize),
    #[error("the CLI has ended")]
    Ended,
    #[error("the terminal of the CLI failed: {0}")]
    Terminal(String),
}

#[async_trait::async_trait]
pub trait LiveCli: Send + Sync {
    fn pid(&self) -> u32;
    fn state(&self) -> CliState;
    fn screen(&self) -> Screen;
    fn resize(&self, cols: u16, rows: u16) -> Result<(), CliError>;
    async fn prompt(&self, delivery: Uuid, stop: &str, text: &str) -> Result<(), CliError>;
    async fn person_typed(&self, bytes: &[u8]) -> Result<(), CliError>;
    async fn stop(&self, grace: Duration) -> CliEnd;
}

#[async_trait::async_trait]
pub trait CliHost: Send + Sync {
    async fn start(
        &self,
        launch: CliLaunch,
        events: mpsc::Sender<CliEvent>,
    ) -> Result<Arc<dyn LiveCli>, CliError>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Typed {
    pub head: String,
    pub paste: String,
    pub tail: String,
}

const HEAD: &str = "busfactory delivery ";
const TAIL: &str = " end of busfactory delivery ";

pub fn frame(delivery: Uuid, stop: &str, prompt: &str) -> Result<Typed, CliError> {
    let paste: String = prompt
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if paste.trim().is_empty() {
        return Err(CliError::EmptyPrompt);
    }
    if paste.len() > PROMPT_MAX {
        return Err(CliError::PromptTooLong(paste.len()));
    }
    Ok(Typed {
        head: format!(
            "{HEAD}{delivery} for stop {stop}. My task for you is the text I paste here: "
        ),
        paste,
        tail: format!("{TAIL}{delivery}"),
    })
}

pub fn delivered(prompt: &str) -> Option<Uuid> {
    let id = prompt.trim().strip_prefix(HEAD)?.get(..36)?;
    prompt
        .trim()
        .ends_with(&format!("{TAIL}{id}"))
        .then(|| Uuid::parse_str(id).ok())
        .flatten()
}
