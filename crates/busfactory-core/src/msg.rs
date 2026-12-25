//! `Msg` and `Command` (02 section 3.1) with the payload types they need.

use std::path::PathBuf;
use std::time::Duration;

use busfactory_graph::Value;
use busfactory_provider::StreamChunk;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::driver::{DriverDef, Isolation, Role};
use crate::ids::{AccountName, DriverName, JunctionId, ModelId, PermissionId, ShiftId, ToolCallId};
use crate::route::RouteRow;
use crate::run::{Progress, ShiftError, ShiftResult, Usage};
use crate::state::value::{map, n, s};
use crate::tool::Artifact;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyCode {
    Char(char),
    Enter,
    Esc,
    Tab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    F(u8),
}

/// Terminal-neutral key event: the engine must compile without crossterm, so the TUI converts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseKind {
    Down,
    Up,
    Move,
    Scroll(i16),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    pub kind: MouseKind,
    pub col: u16,
    pub row: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Pane {
    Instructor,
    Junctions,
    Cards,
    Log,
    Input,
}

impl Pane {
    pub fn as_str(self) -> &'static str {
        match self {
            Pane::Instructor => "instructor",
            Pane::Junctions => "junctions",
            Pane::Cards => "cards",
            Pane::Log => "log",
            Pane::Input => "input",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selection {
    Index(i64),
    Next,
    Prev,
    Clear,
}

/// What a key or a click in the transcript asks of its view state (05 section 3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrOp {
    /// Positive towards older rows. Scrolling away from the bottom stops following.
    Scroll(i32),
    Top,
    /// Back to the newest row, and follow again (the `jump to latest` button).
    Bottom,
    /// Select a call (`Next` and `Prev` walk the calls of the shift).
    Tool(Selection),
    /// Expand or collapse the selected call.
    Toggle,
    /// Step the view one change back in graph time (`[`).
    Back,
    Forward,
    /// Back to now.
    Live,
}

/// What a mouse gesture or a bound key asks of the UI state (05 section 6.1). The TUI turns a
/// hit on its map into one of these, so a click and the key with the same meaning take the same
/// path through `reduce`, and replay sees both alike.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiIntent {
    Focus(Pane),
    FocusNext,
    FocusPrev,
    Select(Pane, Selection),
    /// `lines` is positive towards older rows (up). `sideways` scrolls the card row.
    Scroll {
        pane: Pane,
        lines: i32,
        sideways: bool,
    },
    /// Enter, or a double click: open what the pane has selected.
    Open(Pane),
    ToggleRail,
    SetRailWidth(u16),
    SetLogRows(u16),
    /// `f` in the log: follow the newest row, or hold the place.
    ToggleFollow,
    /// Right click on a shift's card or row, or `m` on the selected one.
    OpenMenu {
        shift: ShiftId,
        col: u16,
        row: u16,
    },
    CloseMenu,
    /// The menu's highlighted item, by index.
    MenuSelect(i64),
    /// Resident memory in MiB, sampled by the loop under `-v`.
    Mem(u32),
    Transcript(TrOp),
    /// A finished shift's transcript came back from disk (a chunk of it, or all).
    Loaded(ShiftId),
    /// The selected row of the open palette, drivers screen or accounts screen.
    Pick(Selection),
    /// Opens the permission modal on the oldest open prompt (`p`, a click on the alert).
    ShowPermission,
}

impl UiIntent {
    pub fn name(self) -> &'static str {
        match self {
            UiIntent::Focus(_) => "focus",
            UiIntent::FocusNext => "focus_next",
            UiIntent::FocusPrev => "focus_prev",
            UiIntent::Select(..) => "select",
            UiIntent::Scroll { .. } => "scroll",
            UiIntent::Open(_) => "open",
            UiIntent::ToggleRail => "toggle_rail",
            UiIntent::SetRailWidth(_) => "set_rail_width",
            UiIntent::SetLogRows(_) => "set_log_rows",
            UiIntent::ToggleFollow => "toggle_follow",
            UiIntent::OpenMenu { .. } => "open_menu",
            UiIntent::CloseMenu => "close_menu",
            UiIntent::MenuSelect(_) => "menu_select",
            UiIntent::Mem(_) => "mem",
            UiIntent::Transcript(_) => "transcript",
            UiIntent::Loaded(_) => "loaded",
            UiIntent::Pick(_) => "pick",
            UiIntent::ShowPermission => "show_permission",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Outcome {
    Succeeded,
    PartialPlus,
    PartialMinus,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Decision {
    Allow,
    AllowSession,
    Deny,
}

#[derive(Clone, PartialEq, Debug)]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub driver: DriverName,
    pub shift: ShiftId,
    pub call: ToolCallId,
    pub tool: SmolStr,
    /// Short human line for the modal, already redacted.
    pub summary: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ToolCall {
    pub id: ToolCallId,
    pub name: SmolStr,
    pub input: serde_json::Value,
    /// Decided by the shift task from `Tool::needs_permission`. A call that needs it is not
    /// executed until `PermissionDecided` allows it.
    pub needs_permission: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct ToolResult {
    pub content: String,
    pub is_error: bool,
    /// Files the call reported; they land in the shift's `meta`.
    pub artifacts: Vec<Artifact>,
    /// Set by `report_artifact`; becomes the card's percentage.
    pub progress: Option<Progress>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    SubagentStart,
    SubagentStop,
    Stop,
    PreCompact,
    Checkpoint,
    SessionEnd,
}

impl HookEvent {
    /// Every event, in the order of the table in 01 section 6.1.
    pub const ALL: [HookEvent; 11] = [
        HookEvent::SessionStart,
        HookEvent::UserPromptSubmit,
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
        HookEvent::SubagentStart,
        HookEvent::SubagentStop,
        HookEvent::Stop,
        HookEvent::PreCompact,
        HookEvent::Checkpoint,
        HookEvent::SessionEnd,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "session_start",
            HookEvent::UserPromptSubmit => "user_prompt_submit",
            HookEvent::PreToolUse => "pre_tool_use",
            HookEvent::PostToolUse => "post_tool_use",
            HookEvent::PostToolUseFailure => "post_tool_use_failure",
            HookEvent::SubagentStart => "subagent_start",
            HookEvent::SubagentStop => "subagent_stop",
            HookEvent::Stop => "stop",
            HookEvent::PreCompact => "pre_compact",
            HookEvent::Checkpoint => "checkpoint",
            HookEvent::SessionEnd => "session_end",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }

    /// The "Can block" column of 01 section 6.1. A timeout on one of these blocks (fail closed).
    pub fn can_block(self) -> bool {
        matches!(
            self,
            HookEvent::UserPromptSubmit
                | HookEvent::PreToolUse
                | HookEvent::SubagentStop
                | HookEvent::Stop
                | HookEvent::Checkpoint
        )
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HookOutcome {
    pub exit_code: i32,
    pub message: Option<String>,
}

/// What the navigator is asked (01 section 7.2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NavigatorKind {
    WhichFile,
    WhichTool,
    RetryOrStop,
    Custom(String),
}

impl NavigatorKind {
    pub fn as_str(&self) -> &str {
        match self {
            NavigatorKind::WhichFile => "which_file",
            NavigatorKind::WhichTool => "which_tool",
            NavigatorKind::RetryOrStop => "retry_or_stop",
            NavigatorKind::Custom(name) => name,
        }
    }
}

impl From<&str> for NavigatorKind {
    fn from(name: &str) -> Self {
        match name {
            "which_file" => NavigatorKind::WhichFile,
            "which_tool" => NavigatorKind::WhichTool,
            "retry_or_stop" => NavigatorKind::RetryOrStop,
            other => NavigatorKind::Custom(other.to_owned()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NavigatorQuestion {
    pub kind: NavigatorKind,
    /// A short, templated view: the file list, the last error, the available tools.
    pub context: String,
    pub choices: Vec<String>,
}

/// Where a navigator answer's `p` came from (Q4).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum PSource {
    Logprob,
    SelfReport,
}

impl PSource {
    pub fn as_str(self) -> &'static str {
        match self {
            PSource::Logprob => "logprob",
            PSource::SelfReport => "self_report",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Verdict {
    Sharp,
    Split,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Sharp => "sharp",
            Verdict::Split => "split",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct NavigatorAnswer {
    pub choice: String,
    /// 0.0..=1.0, from logprobs when the provider gives them, else self-reported.
    pub p: f32,
    pub verdict: Verdict,
    pub latency: Duration,
    /// Not in the spec's struct: the log and `model:navigator:last:<kind>` show it (Q4).
    pub source: PSource,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Checkpoint {
    BeforePlan,
    SameErrorX2,
    BeforeDone,
    Custom(SmolStr),
}

impl Checkpoint {
    pub fn name(&self) -> &str {
        match self {
            Checkpoint::BeforePlan => "before_plan",
            Checkpoint::SameErrorX2 => "same_error_x2",
            Checkpoint::BeforeDone => "before_done",
            Checkpoint::Custom(n) => n,
        }
    }
}

/// What the graph may know about an account. There is deliberately no secret-shaped field:
/// `key_ref` is `keyring:busfactory/<name>`, `env:BUSFACTORY_ACCOUNT_<NAME>_KEY`, `file:<path>` or `none`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct AccountView {
    pub name: AccountName,
    pub provider: SmolStr,
    pub label: String,
    pub default_model: Option<ModelId>,
    pub key_ref: String,
    /// What the account's provider serves, read from the tables at startup (the `/model` picker
    /// draws from this; it never asks the network). Empty when the table lists nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelView>,
}

/// One model of an account as the picker shows it. The fields vary together per model: the price
/// and the capability flags come from the provider's tables for this id.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ModelView {
    pub id: ModelId,
    /// The `[models]` or account alias that names this model, when there is one.
    pub alias: Option<String>,
    pub context_window: u32,
    /// USD per million tokens; `None` when the table has no price (shown as `n/a`).
    pub input_per_mtok: Option<f64>,
    pub output_per_mtok: Option<f64>,
    pub tools: bool,
    pub thinking: bool,
    pub images: bool,
    pub cache: bool,
    pub logprobs: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ShutdownReason {
    UserQuit,
    Forced,
    Signal,
    Error,
}

impl ShutdownReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ShutdownReason::UserQuit => "user_quit",
            ShutdownReason::Forced => "forced",
            ShutdownReason::Signal => "signal",
            ShutdownReason::Error => "error",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Screen {
    Drivers,
    Accounts,
    /// `/model` with no reference: the models of the connected accounts, for this target.
    Models(ModelTarget),
    /// `/login` with no provider: the providers an account can be added for.
    Providers,
    /// `/logout <account>` asks first.
    ConfirmLogout(AccountName),
    /// `/clear` asks first.
    ConfirmClear,
    /// `/cancel` on the lead asks first.
    ConfirmCancel(ShiftId),
    /// `/status`: one shift's numbers.
    ShiftStatus(ShiftId),
    /// `/status @instructor` and `/status @navigator`: the seat's checkpoints or answers so far.
    InstructorStatus,
    NavigatorStatus,
    /// `/cost` with no target: the per-shift table and the session total.
    Cost,
    /// `/route list`: the routes of the project and the user, from `model:routes`.
    Routes,
    /// `/route show <name>` and a refused `/route save`: one text and its summary line,
    /// from `model:route:shown`.
    RouteShow,
    /// `/runs`: the recorded runs, one shift's graph and timeline, an inspector or a replay, as
    /// text from `model:runs:shown`.
    Runs,
    /// `/depot` (#421): the depot pool's drivers and queue. The terminal loop holds its state.
    Depot,
    Telemetry,
}

/// What `Command::SetModel` changes: the lead's model, a seat's, or one shift's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelTarget {
    Lead,
    Instructor,
    Navigator,
    Run(ShiftId),
}

impl ModelTarget {
    /// The word the graph and the log use for it (`lead`, `instructor`, `navigator`, `shift <id>`).
    pub fn label(self) -> String {
        match self {
            ModelTarget::Lead => "lead".into(),
            ModelTarget::Instructor => "instructor".into(),
            ModelTarget::Navigator => "navigator".into(),
            ModelTarget::Run(r) => format!("shift {r}"),
        }
    }

    /// The inverse of `label`, for what the graph holds.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "lead" => Some(ModelTarget::Lead),
            "instructor" => Some(ModelTarget::Instructor),
            "navigator" => Some(ModelTarget::Navigator),
            _ => s.strip_prefix("shift ")?.parse().ok().map(ModelTarget::Run),
        }
    }
}

/// The user-facing verb set the TUI and CLI both produce.
#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    /// `parent` is the shift that asked (None for the user). `run` is the id the caller already
    /// handed out (the `assign_driver` tool answers with it before the loop has seen the command);
    /// without one the reducer makes one. `model` and `account` override the definition's.
    AssignDriver {
        driver: DriverName,
        prompt: String,
        background: bool,
        isolation: Isolation,
        parent: Option<ShiftId>,
        shift: Option<ShiftId>,
        model: Option<String>,
        account: Option<AccountName>,
    },
    /// Moves a foreground wait to the background (`Ctrl+b`).
    Background {
        shift: ShiftId,
    },
    /// A shift that starts from `parent`'s conversation (the lead's when `None`), plus `prompt`.
    /// `run` is the id the caller already handed out.
    Fork {
        prompt: String,
        parent: Option<ShiftId>,
        shift: Option<ShiftId>,
    },
    Cancel {
        shift: ShiftId,
    },
    /// Continues a finished shift with `message`; `parent` is the shift that asked, who gets the
    /// result (None when a surface did).
    Resume {
        shift: ShiftId,
        message: String,
        parent: Option<ShiftId>,
    },
    SendMessage {
        shift: ShiftId,
        text: String,
    },
    Permission {
        id: PermissionId,
        decision: Decision,
    },
    Retry {
        shift: ShiftId,
    },
    Focus(Pane),
    Scroll(Pane, i32),
    Select(Pane, Selection),
    OpenTranscript(ShiftId),
    CloseModal,
    OpenPalette,
    /// The text typed into the palette.
    PaletteText(String),
    OpenHelp,
    /// The drivers screen (`A`) or the accounts screen (`K`).
    OpenScreen(Screen),
    Route {
        name: String,
        input: String,
    },
    LogbookUpdate {
        section: String,
        text: String,
    },
    CreateTransfer {
        outcome: Option<Outcome>,
    },
    Compact {
        shift: ShiftId,
    },
    /// The text typed after `/` in the session log; empty shows every row.
    LogFilter(String),
    Clear,
    Quit {
        force: bool,
    },
    /// Changes the model of `target` from its next request on. `model` is an alias or a full id,
    /// or `off` for a seat. The reducer cannot resolve it (it has no accounts), so it queues the
    /// request and the executor answers with `Msg::ModelSwitched`.
    SetModel {
        target: ModelTarget,
        model: String,
    },
    /// A filesystem step of `/route list`, `show` or `save`. The reducer does nothing with it:
    /// the terminal loop does the step (it owns the directories) and answers with
    /// `Msg::RoutesLoaded`.
    RouteFile(RouteFile),
    /// `/route new <goal>`, `/route new --write <goal>` and `/route edit <name> <change>`:
    /// the lead delegates to the `route-author` in the foreground. With `write` the author's
    /// server is started with `--allow write` for this run, and `edit` names the route to
    /// change (`goal` is then the change). The reducer does nothing with it; the binary sends
    /// the lead the call, because it holds the connections to the servers the author talks to.
    RouteAuthor {
        goal: String,
        write: bool,
        edit: Option<String>,
    },
    /// `/runs ...`: read a recorded run (#284). The reducer does nothing with it: the terminal
    /// loop reads the trace store and answers with `Msg::RunsLoaded`.
    Runs(RunsQuery),
    /// `/sessions` and `/tap <session>`: look at the Claude Code sessions open in other terminals
    /// (#355). Read-only. The reducer does nothing with it; the terminal loop answers with
    /// `Msg::RunsLoaded` and opens the runs screen, which shows the same text `busfactory sessions`
    /// prints.
    Sessions(SessionsQuery),
}

/// What `/sessions` and `/tap` ask for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SessionsQuery {
    /// The live sessions, one line each.
    List,
    /// One session's tap: header, graph, timeline, intent and what control is available.
    Tap(String),
}

/// What `/runs` asks of the recorded runs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RunsQuery {
    /// Every shift, one line each.
    All,
    /// One shift's graph and timeline, or with `node` the inspector of one driver, tool use or
    /// attempt.
    Inspect { shift: String, node: Option<String> },
    /// The offline replay of one shift.
    Replay(String),
    /// Two recorded runs side by side (#294).
    Compare { a: String, b: String },
    /// What replaying and re-running one recorded shift would need (#294).
    Repro(String),
}

/// What `Command::RouteFile` asks the loop to do with the route files.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RouteFile {
    List,
    Show(String),
    /// `/route pin <name>`: the route stays on the main screen, through Esc, until `Unpin` (#528).
    Pin(String),
    /// `/route unpin`.
    Unpin,
    Timeline(Option<String>),
    /// Writes `model:route:draft` as `name`, in the user's directory with `user`.
    Save {
        name: String,
        user: bool,
        force: bool,
    },
}

/// The text `/route show` opens: the file (or the validator's findings), and one line under it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteShown {
    pub name: String,
    pub text: String,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub enum Msg {
    // terminal
    Key(KeyEvent),
    Mouse(MouseEvent),
    /// A gesture or key that only changes UI state.
    Ui(UiIntent),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// 30 Hz while `view:animating`, else not sent at all.
    Tick,
    // user intent
    SubmitPrompt {
        text: String,
    },
    Command(Command),
    // engine facts
    ShiftStarted {
        shift: ShiftId,
        driver: DriverName,
        role: Role,
        parent: Option<ShiftId>,
        model: ModelId,
        account: AccountName,
    },
    /// Coalesced chunks of one frame.
    Stream {
        shift: ShiftId,
        chunks: Vec<StreamChunk>,
    },
    ToolCallRequested {
        shift: ShiftId,
        call: ToolCall,
    },
    ToolCallFinished {
        shift: ShiftId,
        call_id: ToolCallId,
        result: ToolResult,
        duration: Duration,
    },
    PermissionNeeded {
        request: PermissionRequest,
    },
    PermissionDecided {
        id: PermissionId,
        decision: Decision,
        /// Why, when nobody was asked (`"no tty"`).
        reason: Option<String>,
    },
    ShiftFinished {
        shift: ShiftId,
        result: ShiftResult,
    },
    ShiftFailed {
        shift: ShiftId,
        error: ShiftError,
    },
    UsageUpdate {
        shift: ShiftId,
        usage: Usage,
    },
    HookFired {
        shift: Option<ShiftId>,
        event: HookEvent,
        outcome: HookOutcome,
    },
    NavigatorAnswered {
        junction: JunctionId,
        question: NavigatorQuestion,
        answer: NavigatorAnswer,
    },
    InstructorSpoke {
        checkpoint: Checkpoint,
        advice: String,
        tokens_read: u64,
    },
    CheckpointHit {
        checkpoint: Checkpoint,
        detail: String,
    },
    Compacted {
        shift: ShiftId,
        pre_tokens: u64,
    },
    TransferWritten {
        path: PathBuf,
    },
    // infra
    DriversReloaded {
        defs: Vec<DriverDef>,
        warnings: Vec<String>,
    },
    /// One info line for the session log, for what changed outside the shift loop (a reload, a tool
    /// added at the keyboard). It carries no secret: its writers build the text themselves.
    Said {
        text: String,
    },
    AccountsReloaded {
        accounts: Vec<AccountView>,
    },
    IoError {
        context: String,
        error: String,
    },
    Shutdown {
        reason: ShutdownReason,
    },
    /// An account operation the terminal ran off the UI thread has finished. `op` is `add`,
    /// `test`, `disable` or `remove`; `text` is the line the Accounts screen shows. The graph
    /// logs the outcome only, never the text.
    AccountOpDone {
        op: String,
        account: String,
        ok: bool,
        text: String,
    },
    /// A browser login the terminal started has something to show: the authorization address, or
    /// the device code. `line` is for the modal only; the graph and the logs never keep it.
    AccountPrompt {
        account: String,
        line: String,
    },
    /// The executor's answer to a queued `Command::SetModel` (`id` is the request's). `Ok(None)`
    /// is a seat turned off; `Err` is why nothing changed.
    ModelSwitched {
        id: u64,
        target: ModelTarget,
        to: Result<Option<(ModelId, AccountName)>, String>,
    },
    /// A fallback moved the shift to another account before the first token of a turn (F9). The
    /// card shows `↷ <to>` and `model:shift:<id>:meta` carries the final account.
    ShiftSwitched {
        shift: ShiftId,
        from: AccountName,
        to: AccountName,
        model: ModelId,
    },
    /// The route files as the loop found them, after a list, a show or a save. `rows` replaces
    /// `model:routes` (the prompt's `/fix` family reads the names), `shown` replaces
    /// `model:route:shown` when there is one, and `said` goes to the session log.
    RoutesLoaded {
        rows: Vec<RouteRow>,
        shown: Option<RouteShown>,
        said: Option<String>,
    },
    /// What `/runs` read, as text for the shifts screen: replaces `model:runs:shown`.
    RunsLoaded {
        title: String,
        text: String,
    },
    /// The persist effect finished a snapshot. Not in 02 section 3.1: something has to reset
    /// `model:persist:due`, and only a commit can do it.
    Persisted,
    /// A message a client of `busfactory mcp` sent through the session's control socket (#274). `msg`
    /// is exactly what the keyboard would have produced for the same line, and the reducer runs
    /// it through the same arm; `client` is the name the client gave (control characters taken
    /// out), and everything `msg` writes to the log or a shift's meta carries `via: "mcp"` with it.
    Via {
        client: String,
        msg: Box<Msg>,
    },
    /// A client of the control socket connected, went away, or had a line refused. The session
    /// log says so, tagged like `Via`.
    Client {
        name: String,
        event: ClientEvent,
    },
}

/// What `Msg::Client` reports.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ClientEvent {
    Connected,
    Disconnected,
    /// A line the session would not take, and why (already free of anything secret).
    Refused(String),
    /// What an attached session or a step of it did (#322), as one line (already free of anything secret).
    Note(String),
}

impl Msg {
    /// The commit intent. Stable names; they end up in the commit log and in tests.
    pub fn name(&self) -> &'static str {
        match self {
            Msg::Key(_) => "Key",
            Msg::Mouse(_) => "Mouse",
            Msg::Ui(_) => "Ui",
            Msg::Resize { .. } => "Resize",
            Msg::Tick => "Tick",
            Msg::SubmitPrompt { .. } => "SubmitPrompt",
            Msg::Command(_) => "Command",
            Msg::ShiftStarted { .. } => "ShiftStarted",
            Msg::Stream { .. } => "Stream",
            Msg::ToolCallRequested { .. } => "ToolCallRequested",
            Msg::ToolCallFinished { .. } => "ToolCallFinished",
            Msg::PermissionNeeded { .. } => "PermissionNeeded",
            Msg::PermissionDecided { .. } => "PermissionDecided",
            Msg::ShiftFinished { .. } => "ShiftFinished",
            Msg::ShiftFailed { .. } => "ShiftFailed",
            Msg::UsageUpdate { .. } => "UsageUpdate",
            Msg::HookFired { .. } => "HookFired",
            Msg::NavigatorAnswered { .. } => "NavigatorAnswered",
            Msg::InstructorSpoke { .. } => "InstructorSpoke",
            Msg::CheckpointHit { .. } => "CheckpointHit",
            Msg::Compacted { .. } => "Compacted",
            Msg::TransferWritten { .. } => "TransferWritten",
            Msg::DriversReloaded { .. } => "DriversReloaded",
            Msg::Said { .. } => "Said",
            Msg::AccountsReloaded { .. } => "AccountsReloaded",
            Msg::AccountOpDone { .. } => "AccountOpDone",
            Msg::AccountPrompt { .. } => "AccountPrompt",
            Msg::IoError { .. } => "IoError",
            Msg::Shutdown { .. } => "Shutdown",
            Msg::ModelSwitched { .. } => "ModelSwitched",
            Msg::ShiftSwitched { .. } => "ShiftSwitched",
            Msg::RoutesLoaded { .. } => "RoutesLoaded",
            Msg::RunsLoaded { .. } => "RunsLoaded",
            Msg::Persisted => "Persisted",
            // A client's message is the keyboard's message: the same intent in the commit log.
            Msg::Via { msg, .. } => msg.name(),
            Msg::Client { .. } => "Client",
        }
    }

    /// The message a key would have sent: itself, or what a `Via` carries.
    pub fn inner(&self) -> &Msg {
        match self {
            Msg::Via { msg, .. } => msg.inner(),
            other => other,
        }
    }

    /// The redacted payload for `model:last_msg` and `msgs.jsonl`: ids, counts and lengths,
    /// never text content. A key press carries nothing at all, since it may be a password.
    pub fn summary(&self) -> Value {
        let name = s(self.name());
        let len = |t: &str| n(t.len());
        match self {
            Msg::Key(_) | Msg::Mouse(_) | Msg::Tick | Msg::Persisted => map([("msg", name)]),
            Msg::Ui(i) => map([("msg", name), ("intent", s(i.name()))]),
            Msg::Resize { cols, rows } => {
                map([("msg", name), ("cols", n(*cols)), ("rows", n(*rows))])
            }
            Msg::SubmitPrompt { text } => map([("msg", name), ("len", len(text))]),
            Msg::Command(c) => map([("msg", name), ("command", s(command_name(c)))]),
            Msg::ShiftStarted { shift, .. } | Msg::ShiftSwitched { shift, .. } => {
                map([("msg", name), ("shift", s(&shift.to_string()))])
            }
            Msg::Stream { shift, chunks } => {
                let bytes: usize = chunks
                    .iter()
                    .map(|c| match c {
                        StreamChunk::TextDelta(t) | StreamChunk::ThinkingDelta(t) => t.len(),
                        StreamChunk::ToolUseInputDelta { json_fragment, .. } => json_fragment.len(),
                        _ => 0,
                    })
                    .sum();
                map([
                    ("msg", name),
                    ("shift", s(&shift.to_string())),
                    ("chunks", n(chunks.len())),
                    ("bytes", n(bytes)),
                ])
            }
            Msg::ToolCallRequested { shift, call } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                ("call", s(&call.id.0.to_string())),
                ("input_bytes", n(call.input.to_string().len())),
            ]),
            Msg::ToolCallFinished {
                shift,
                call_id,
                result,
                duration,
            } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                ("call", s(&call_id.0.to_string())),
                ("bytes", len(&result.content)),
                ("ok", Value::Bool(!result.is_error)),
                ("ms", n(duration.as_millis())),
            ]),
            Msg::PermissionNeeded { request } => map([
                ("msg", name),
                ("id", s(&request.id.to_string())),
                ("shift", s(&request.shift.to_string())),
            ]),
            Msg::PermissionDecided { id, decision, .. } => map([
                ("msg", name),
                ("id", s(&id.to_string())),
                ("allowed", Value::Bool(*decision != Decision::Deny)),
            ]),
            Msg::ShiftFinished { shift, result } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                ("turns", n(result.turns)),
                ("summary_len", len(&result.summary)),
            ]),
            Msg::ShiftFailed { shift, error } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                ("kind", s(error.kind.as_str())),
            ]),
            Msg::UsageUpdate { shift, usage } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                (
                    "tokens",
                    n(usage.input_tokens.saturating_add(usage.output_tokens)),
                ),
            ]),
            Msg::HookFired {
                shift,
                event,
                outcome,
            } => map([
                ("msg", name),
                (
                    "shift",
                    shift.map(|r| s(&r.to_string())).unwrap_or(Value::Null),
                ),
                ("event", s(event.as_str())),
                ("exit_code", n(outcome.exit_code)),
            ]),
            Msg::NavigatorAnswered {
                junction, question, ..
            } => map([
                ("msg", name),
                ("junction", n(junction.0)),
                ("kind", s(question.kind.as_str())),
            ]),
            Msg::InstructorSpoke {
                checkpoint,
                advice,
                tokens_read,
            } => map([
                ("msg", name),
                ("checkpoint", s(checkpoint.name())),
                ("advice_len", len(advice)),
                ("tokens_read", n(*tokens_read)),
            ]),
            Msg::CheckpointHit { checkpoint, detail } => map([
                ("msg", name),
                ("checkpoint", s(checkpoint.name())),
                ("detail_len", len(detail)),
            ]),
            Msg::Compacted { shift, pre_tokens } => map([
                ("msg", name),
                ("shift", s(&shift.to_string())),
                ("pre_tokens", n(*pre_tokens)),
            ]),
            Msg::TransferWritten { path } => {
                map([("msg", name), ("path_len", n(path.as_os_str().len()))])
            }
            Msg::DriversReloaded { defs, warnings } => map([
                ("msg", name),
                ("defs", n(defs.len())),
                ("warnings", n(warnings.len())),
            ]),
            Msg::Said { text } => map([("msg", name), ("text_len", len(text))]),
            Msg::AccountsReloaded { accounts } => {
                map([("msg", name), ("accounts", n(accounts.len()))])
            }
            Msg::AccountPrompt { line, .. } => map([("msg", name), ("line_len", len(line))]),
            Msg::AccountOpDone { ok, text, .. } => map([
                ("msg", name),
                ("ok", Value::Bool(*ok)),
                ("text_len", len(text)),
            ]),
            Msg::IoError { context, error } => map([
                ("msg", name),
                ("context_len", len(context)),
                ("error_len", len(error)),
            ]),
            Msg::Shutdown { reason } => map([("msg", name), ("reason", s(reason.as_str()))]),
            Msg::ModelSwitched { id, to, .. } => map([
                ("msg", name),
                ("id", n(*id)),
                ("ok", Value::Bool(to.is_ok())),
            ]),
            Msg::RoutesLoaded { rows, shown, .. } => map([
                ("msg", name),
                ("rows", n(rows.len())),
                ("shown", Value::Bool(shown.is_some())),
            ]),
            Msg::RunsLoaded { text, .. } => map([("msg", name), ("text_len", len(text))]),
            Msg::Via { client, msg } => {
                let inner = msg.summary();
                let inner = crate::state::value::with(&inner, "via", s("mcp"));
                crate::state::value::with(&inner, "client", s(client))
            }
            Msg::Client {
                name: client,
                event,
            } => {
                let what = match event {
                    ClientEvent::Connected => "connected",
                    ClientEvent::Disconnected => "disconnected",
                    ClientEvent::Refused(_) => "refused",
                    ClientEvent::Note(_) => "note",
                };
                map([
                    ("msg", name),
                    ("event", s(what)),
                    ("via", s("mcp")),
                    ("client", s(client)),
                ])
            }
        }
    }
}

/// The verb alone, no arguments.
pub fn command_name(c: &Command) -> &'static str {
    match c {
        Command::AssignDriver { .. } => "assign_driver",
        Command::Background { .. } => "background",
        Command::Fork { .. } => "fork",
        Command::Cancel { .. } => "cancel",
        Command::Resume { .. } => "resume",
        Command::SendMessage { .. } => "send_message",
        Command::Permission { .. } => "permission",
        Command::Retry { .. } => "retry",
        Command::Focus(_) => "focus",
        Command::Scroll(..) => "scroll",
        Command::Select(..) => "select",
        Command::OpenTranscript(_) => "open_transcript",
        Command::CloseModal => "close_modal",
        Command::OpenPalette => "open_palette",
        Command::PaletteText(_) => "palette_text",
        Command::OpenScreen(_) => "open_screen",
        Command::OpenHelp => "open_help",
        Command::Route { .. } => "route",
        Command::LogbookUpdate { .. } => "logbook_update",
        Command::CreateTransfer { .. } => "create_transfer",
        Command::Compact { .. } => "compact",
        Command::LogFilter(_) => "log_filter",
        Command::Clear => "clear",
        Command::Quit { .. } => "quit",
        Command::SetModel { .. } => "set_model",
        Command::RouteFile(_) => "route_file",
        Command::RouteAuthor { .. } => "route_author",
        Command::Runs(_) => "runs",
        Command::Sessions(_) => "sessions",
    }
}
