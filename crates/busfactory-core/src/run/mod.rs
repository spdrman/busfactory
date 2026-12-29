//! Runs and conversations (02 section 5), and the task that drives one (02 section 3.3).

mod budget;
mod coalesce;
mod fallback;
mod loop_;
mod model;
pub mod result;
pub mod transcript;

mod compact;
pub mod done;

pub use budget::{Budgets, RunCost};
pub use compact::{AutoTransfer, ModelCompactor};
pub use fallback::Fallback;
pub use loop_::{
    spawn, Compactor, ModelSwitch, ShiftConfig, ShiftDeps, ShiftHandle, ShiftMail, Start,
    MAILBOX_CAPACITY, STREAM_CAPACITY,
};
pub use model::{expand, resolve_model, ModelDefaults};

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use busfactory_graph::StoreHandle;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub use busfactory_provider::{ContentBlock, Message, MessageRole, Usage};

use crate::driver::{Isolation, Role};
use crate::ids::{AccountName, DriverName, ModelId, PermissionId, SessionId, ShiftId};
use crate::worktree::WorktreeInfo;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ShiftStatus {
    Queued,
    Starting,
    Running,
    WaitingPermission(PermissionId),
    WaitingUser,
    Compacting,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Denied,
}

impl ShiftStatus {
    /// The string stored in `model:shift:<id>:status`.
    pub fn as_value(self) -> String {
        match self {
            ShiftStatus::WaitingPermission(id) => format!("waiting_permission:{id}"),
            other => other.name().to_owned(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            ShiftStatus::Queued => "queued",
            ShiftStatus::Starting => "starting",
            ShiftStatus::Running => "running",
            ShiftStatus::WaitingPermission(_) => "waiting_permission",
            ShiftStatus::WaitingUser => "waiting_user",
            ShiftStatus::Compacting => "compacting",
            ShiftStatus::Completed => "completed",
            ShiftStatus::Partial => "partial",
            ShiftStatus::Failed => "failed",
            ShiftStatus::Cancelled => "cancelled",
            ShiftStatus::Denied => "denied",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        if let Some(id) = s.strip_prefix("waiting_permission:") {
            return id.parse().ok().map(ShiftStatus::WaitingPermission);
        }
        Some(match s {
            "queued" => ShiftStatus::Queued,
            "starting" => ShiftStatus::Starting,
            "running" => ShiftStatus::Running,
            "waiting_user" => ShiftStatus::WaitingUser,
            "compacting" => ShiftStatus::Compacting,
            "completed" => ShiftStatus::Completed,
            "partial" => ShiftStatus::Partial,
            "failed" => ShiftStatus::Failed,
            "cancelled" => ShiftStatus::Cancelled,
            "denied" => ShiftStatus::Denied,
            _ => return None,
        })
    }

    /// Holds an orchestrator slot: started and not yet finished.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            ShiftStatus::Starting
                | ShiftStatus::Running
                | ShiftStatus::WaitingPermission(_)
                | ShiftStatus::WaitingUser
                | ShiftStatus::Compacting
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ShiftStatus::Completed
                | ShiftStatus::Partial
                | ShiftStatus::Failed
                | ShiftStatus::Cancelled
                | ShiftStatus::Denied
        )
    }
}

/// The card's percentage (05 section 2.6).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Progress {
    Indeterminate,
    Fraction(f32),
    Done,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: ShiftId,
    pub session: SessionId,
    pub parent: Option<ShiftId>,
    pub depth: u8,
    pub driver: DriverName,
    pub role: Role,
    pub model: ModelId,
    pub account: AccountName,
    pub status: ShiftStatus,
    pub background: bool,
    pub isolation: Isolation,
    pub started_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
    pub turns: u32,
    pub usage: Usage,
    pub progress: Progress,
    /// "maps the repo": from the definition or the prompt's first line.
    pub label: SmolStr,
    /// Handle into the side store (03 section 8).
    pub transcript: StoreHandle,
}

/// What a finished shift hands back (01 section 5.3). Artifacts and the worktree join it with the
/// tools and isolation that produce them.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ShiftResult {
    pub shift_id: ShiftId,
    pub driver: DriverName,
    pub status: ShiftStatus,
    pub turns: u32,
    pub usage: Usage,
    /// The final assistant text, capped at `ToolLimits::result_max_bytes`.
    pub summary: String,
    /// The full text when `summary` was capped.
    pub summary_file: Option<PathBuf>,
    pub duration: Duration,
    pub error: Option<ShiftError>,
    /// The shift's worktree when it was dirty and so was kept (09 section 7); a clean one is
    /// removed at the end of the shift and not reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeInfo>,
    /// True when the driver's `done_when` or `output_schema` was checked and passed at the end of
    /// the shift; false when neither is set or the shift did not get there (01 section 5.3).
    #[serde(default)]
    pub verified: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ShiftErrorKind {
    Provider,
    /// The credential was rejected (06 section 3, exit 4). Never retried.
    Auth,
    /// The account's allowance or billing cap is spent (exit 4, like a rejected credential).
    /// Never retried; the banner names the account.
    Quota,
    /// The provider refused the content. Never retried, and no fault of the account.
    ContentFilter,
    Tool,
    Budget,
    Denied,
    Internal,
}

impl ShiftErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ShiftErrorKind::Provider => "provider",
            ShiftErrorKind::Auth => "auth",
            ShiftErrorKind::Quota => "quota",
            ShiftErrorKind::ContentFilter => "content_filter",
            ShiftErrorKind::Tool => "tool",
            ShiftErrorKind::Budget => "budget",
            ShiftErrorKind::Denied => "denied",
            ShiftErrorKind::Internal => "internal",
        }
    }
}

/// Why a shift ended `Failed`. The message is already redacted.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, thiserror::Error)]
#[error("{}: {message}", kind.as_str())]
pub struct ShiftError {
    pub kind: ShiftErrorKind,
    pub message: String,
    pub retryable: bool,
}

/// The conversation a shift task owns. The graph holds only a handle to its transcript.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Conversation {
    pub system: String,
    pub messages: Vec<Message>,
    /// Index of the summary message.
    pub compact_boundary: Option<usize>,
    pub usage: Usage,
}

impl Conversation {
    /// Adds a user turn: every `tool_use` still waiting for its result gets an error one, and
    /// when the last message is already a user turn the text joins it as a block (two user
    /// turns in a row are not valid for every provider). A fork's task and a resumed shift's
    /// message both go in this way.
    pub fn push_user_text(&mut self, text: String) {
        let waiting: Vec<_> = match self.messages.last() {
            Some(m) if m.role == MessageRole::Assistant => m
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { id, .. } => Some(*id),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut blocks: Vec<ContentBlock> = waiting
            .into_iter()
            .map(|id| ContentBlock::ToolResult {
                id,
                content: "not run: the shift stopped before this call".into(),
                is_error: true,
            })
            .collect();
        blocks.push(ContentBlock::Text(text));
        match self.messages.last_mut() {
            Some(m) if m.role == MessageRole::User => m.blocks.extend(blocks),
            _ => self.messages.push(Message {
                role: MessageRole::User,
                blocks,
                at: SystemTime::UNIX_EPOCH,
            }),
        }
    }
}
