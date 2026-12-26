use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::journal::{recover, CliFact, CliJournal, Next};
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
    pub session: Uuid,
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
    if !restart.yes {
        return Err(ResumeError::NoYes);
    }
    if restart.approved != Some(restart.digest) {
        return Err(ResumeError::ApprovalChanged);
    }
    let broken = |e: std::io::Error| ResumeError::Journal(e.to_string());
    let mut journal = CliJournal::open(restart.dir, restart.attempt).map_err(broken)?;
    let recovered = recover(&journal.records().map_err(broken)?);
    let mut plans = Vec::new();
    for (cli, found) in recovered {
        if let Some((pid, began)) = &found.leftover {
            if restart.ground.began(*pid).await.as_deref() == Some(began.as_str()) {
                restart.ground.end(*pid).await;
            }
            journal
                .record(cli, CliFact::Ended { end: CliEnd::Lost })
                .map_err(broken)?;
        }
        let session = found.session;
        let action = match found.next {
            Next::StartFresh => Action::StartFresh {
                session: Uuid::now_v7(),
            },
            Next::ResumeSession => Action::ResumeSession { session },
            Next::LookForDelivery { .. } if restart.resend.contains(&cli) => Action::SendAgain {
                session,
                delivery: Uuid::now_v7(),
            },
            Next::LookForDelivery { delivery } => {
                let seen = restart
                    .ground
                    .delivery_seen(session, &found.cwd, delivery)
                    .await;
                if seen == Some(true) {
                    journal
                        .record(cli, CliFact::PromptSeen { delivery })
                        .map_err(broken)?;
                    Action::ResumeSession { session }
                } else {
                    Action::AskDelivery { delivery }
                }
            }
            Next::ReportResult {
                completed,
                summary_file,
            } => Action::ReportResult {
                completed,
                summary_file,
            },
            Next::ReportEnd { end } => Action::ReportEnd { end },
            Next::AskPerson => Action::AskPerson,
        };
        plans.push(Plan {
            cli,
            stop: found.stop,
            attempt: found.attempt,
            account: found.account,
            session,
            cwd: found.cwd,
            action,
        });
    }
    Ok(plans)
}

pub fn transcript(claude_home: &Path, cwd: &Path, session: Uuid) -> PathBuf {
    let folder: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    claude_home
        .join("projects")
        .join(folder)
        .join(format!("{session}.jsonl"))
}

pub struct System {
    pub claude_home: PathBuf,
}

#[async_trait::async_trait]
impl Ground for System {
    async fn began(&self, pid: u32) -> Option<String> {
        let out = tokio::task::spawn_blocking(move || {
            use crate::process::Run;
            std::process::Command::new("ps")
                .args(["-o", "lstart=", "-p", &pid.to_string()])
                .env("LC_ALL", "C")
                .run_output()
        })
        .await
        .ok()?
        .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    }

    async fn end(&self, pid: u32) {
        #[cfg(unix)]
        {
            use rustix::process::{kill_process, test_kill_process, Pid, Signal};
            let Some(target) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
                return;
            };
            let _ = kill_process(target, Signal::TERM);
            for _ in 0..20 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if test_kill_process(target).is_err() {
                    return;
                }
            }
            let _ = kill_process(target, Signal::KILL);
        }
    }

    async fn delivery_seen(&self, session: Uuid, cwd: &Path, delivery: Uuid) -> Option<bool> {
        let path = transcript(&self.claude_home, cwd, session);
        let text = tokio::task::spawn_blocking(move || std::fs::read_to_string(path))
            .await
            .ok()?
            .ok()?;
        let head = format!("busfactory delivery {delivery} ");
        let tail = format!("end of busfactory delivery {delivery}");
        Some(text.lines().any(|l| l.contains(&head) && l.contains(&tail)))
    }
}
