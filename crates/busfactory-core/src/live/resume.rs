use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::watch::CliEnd;

pub const RESUME_PROMPT: &str =
    "busfactory restarted. Go on with this stop where you left off, and finish with stop_result.";

#[async_trait::async_trait]
pub trait Ground: Send + Sync {
    async fn began(&self, pid: u32) -> Option<String>;
    async fn end(&self, pid: u32);
    async fn delivery_seen(&self, session: Uuid, cwd: &Path, delivery: Uuid) -> Option<bool>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    StartFresh {
        session: Uuid,
    },
    ResumeSession {
        session: Uuid,
    },
    SendAgain {
        session: Uuid,
        delivery: Uuid,
    },
    AskDelivery {
        delivery: Uuid,
    },
    AskPerson,
    ReportResult {
        completed: bool,
        summary_file: String,
    },
    ReportEnd {
        end: CliEnd,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Plan {
    pub cli: Uuid,
    pub stop: String,
    pub attempt: u32,
    pub account: String,
    pub cwd: PathBuf,
    pub action: Action,
}

#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    #[error("nothing goes on after a restart without a yes from a person")]
    NoYes,
    #[error("the approval of this route no longer fits it: approve it again")]
    ApprovalChanged,
    #[error("the CLI journal cannot be used: {0}")]
    Journal(String),
}

pub struct Restart<'a> {
    pub dir: &'a Path,
    pub attempt: Uuid,
    pub ground: &'a dyn Ground,
    pub yes: bool,
    pub approved: Option<&'a str>,
    pub digest: &'a str,
    pub resend: &'a BTreeSet<Uuid>,
}

pub async fn resume(restart: &Restart<'_>) -> Result<Vec<Plan>, ResumeError> {
    let _ = restart;
    unimplemented!()
}
