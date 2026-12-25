use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::watch::CliEnd;

pub const CLI_JOURNAL_VERSION: u32 = 1;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
pub enum CliFact {
    Starting {
        stop: String,
        attempt: u32,
        account: String,
        session: Uuid,
        cwd: PathBuf,
        replaces: Option<Uuid>,
    },
    Started {
        pid: u32,
        began: String,
    },
    Session {
        session: Uuid,
    },
    PromptSending {
        delivery: Uuid,
        sha256: String,
    },
    PromptSeen {
        delivery: Uuid,
    },
    Result {
        completed: bool,
        summary_file: String,
    },
    Ended {
        end: CliEnd,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct CliRecord {
    pub version: u32,
    pub seq: u64,
    pub at_unix_ms: u64,
    pub cli: Uuid,
    #[serde(flatten)]
    pub fact: CliFact,
}

pub fn encode(record: &CliRecord) -> serde_json::Result<String> {
    Ok(serde_json::to_string(record)? + "\n")
}

pub fn decode(text: &str) -> Result<Vec<CliRecord>, String> {
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    let mut out = Vec::new();
    for (i, line) in whole.lines().enumerate() {
        let at = i + 1;
        #[derive(Deserialize)]
        struct Head {
            version: u32,
        }
        let head: Head = serde_json::from_str(line).map_err(|e| format!("line {at}: {e}"))?;
        if head.version > CLI_JOURNAL_VERSION {
            return Err(format!(
                "line {at}: written by a newer busfactory (version {}, this build reads {CLI_JOURNAL_VERSION})",
                head.version
            ));
        }
        let record: CliRecord =
            serde_json::from_str(line).map_err(|e| format!("line {at}: {e}"))?;
        if record.seq != at as u64 {
            return Err(format!(
                "line {at}: sequence {} is out of place",
                record.seq
            ));
        }
        out.push(record);
    }
    Ok(out)
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Next {
    StartFresh,
    ResumeSession,
    LookForDelivery {
        delivery: Uuid,
    },
    ReportResult {
        completed: bool,
        summary_file: String,
    },
    ReportEnd {
        end: CliEnd,
    },
    AskPerson,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Recovered {
    pub stop: String,
    pub attempt: u32,
    pub account: String,
    pub session: Uuid,
    pub cwd: PathBuf,
    pub leftover: Option<(u32, String)>,
    pub next: Next,
}

pub fn recover(records: &[CliRecord]) -> BTreeMap<Uuid, Recovered> {
    let mut out: BTreeMap<Uuid, Recovered> = BTreeMap::new();
    for record in records {
        if let CliFact::Starting {
            stop,
            attempt,
            account,
            session,
            cwd,
            replaces,
        } = &record.fact
        {
            let old = replaces.and_then(|old| out.remove(&old));
            out.insert(
                record.cli,
                Recovered {
                    stop: stop.clone(),
                    attempt: *attempt,
                    account: account.clone(),
                    session: *session,
                    cwd: cwd.clone(),
                    leftover: None,
                    next: old
                        .filter(|old| old.session == *session)
                        .map_or(Next::StartFresh, |old| old.next),
                },
            );
            continue;
        }
        let Some(cli) = out.get_mut(&record.cli) else {
            continue;
        };
        let settled = matches!(cli.next, Next::ReportResult { .. });
        match &record.fact {
            CliFact::Started { pid, began } => cli.leftover = Some((*pid, began.clone())),
            CliFact::Session { session } => cli.session = *session,
            CliFact::Result {
                completed,
                summary_file,
            } => {
                cli.next = Next::ReportResult {
                    completed: *completed,
                    summary_file: summary_file.clone(),
                }
            }
            CliFact::Ended { end } => {
                cli.leftover = None;
                if !settled && !matches!(end, CliEnd::Stopped | CliEnd::Lost) {
                    cli.next = Next::ReportEnd { end: end.clone() };
                }
            }
            CliFact::PromptSending { delivery, .. } if !settled => {
                cli.next = Next::LookForDelivery {
                    delivery: *delivery,
                }
            }
            CliFact::PromptSeen { delivery }
                if cli.next
                    == Next::LookForDelivery {
                        delivery: *delivery,
                    } =>
            {
                cli.next = Next::ResumeSession
            }
            CliFact::Unknown if !settled => cli.next = Next::AskPerson,
            CliFact::Starting { .. }
            | CliFact::PromptSending { .. }
            | CliFact::PromptSeen { .. }
            | CliFact::Unknown => {}
        }
    }
    out
}

pub struct CliJournal {
    file: std::fs::File,
    seq: u64,
}

pub fn journal_path(dir: &std::path::Path, attempt: Uuid) -> PathBuf {
    dir.join(format!("clis-{attempt}.jsonl"))
}

impl CliJournal {
    pub fn open(dir: &std::path::Path, attempt: Uuid) -> std::io::Result<Self> {
        let _ = (dir, attempt);
        unimplemented!()
    }

    pub fn records(&self) -> std::io::Result<Vec<CliRecord>> {
        unimplemented!()
    }

    pub fn record(&mut self, cli: Uuid, fact: CliFact) -> std::io::Result<()> {
        let _ = (cli, fact, &self.file, self.seq);
        unimplemented!()
    }
}
