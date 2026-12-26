//! Engine: definitions, shifts, tools, hooks, continuity, orchestrator.
#![forbid(unsafe_code)]

pub mod accounts;
pub mod app;
pub mod assist;
pub mod attach;
pub mod attach_pool;
pub mod config;
pub mod context;
pub mod continuity;
pub mod credentials;
pub mod driver;
pub mod effects;
pub mod error;
pub mod hooks;
pub mod ids;
pub mod instructor;
pub mod live;
pub mod live_tools;
pub mod mcp;
pub mod mcp_caps;
pub mod mcp_tools;
pub mod mem;
pub mod msg;
pub mod navigator;
pub mod orchestrator;
pub mod permission;
pub mod persist;
pub mod process;
pub mod redact;
pub mod remote;
pub mod replay;
pub mod route;
pub mod run;
pub mod shown;
pub mod skill;
pub mod state;
pub mod text;
pub mod tool;
pub mod tools;
pub mod triggers;
pub mod worktree;

pub use accounts::{AccountRegistry, SelectError, SelectHints};
pub use app::{App, Ticker, MSG_CAPACITY};
pub use assist::{Assist, InstructorSeat, NavigatorSeat, Seat};
pub use credentials::{
    AccountCredential, CredentialSource, CredentialStore, FakeOAuth, KeyRef, Keychain,
    KeychainError, MemoryKeychain, OAuthFlow, OAuthTokens, StoreHealth,
};
pub use driver::*;
pub use effects::{Effect, Effects, PendingTool, SpawnSpec};
pub use error::{BusfactoryError, CredentialError};
pub use hooks::{Blocked, Fired, HookInput, HookRunner, HookTransport, Ran};
pub use ids::*;
pub use msg::*;
pub use orchestrator::{
    parse_mention, parse_mentions, Launcher, Limits, Orchestrator, Roster, Waited,
};
pub use redact::Redactor;
pub use run::*;
pub use tool::*;
pub use tools::{
    effective_tools, AssignDriver, Bash, CreateTransfer, EffectiveTools, Fork, Gate, JobView,
    LogbookUpdate, MemoryAppend, MemoryRead, MemoryWrite, Recall, ResumeShift, RouteEnded,
    RunRoute, Sandbox, SendMessage, ShellDeny, ToolExecutor, ToolRegistry, WebFetch, WebFetcher,
};
pub use triggers::Triggers;
pub use worktree::WorktreeInfo;
