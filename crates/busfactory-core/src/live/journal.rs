use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::watch::CliEnd;
use crate::route::sched::Status;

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
    Cost {
        usd_micros: u64,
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
    seen: bool,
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
            let old = replaces
                .and_then(|old| out.remove(&old))
                .filter(|old| old.session == *session);
            out.insert(
                record.cli,
                Recovered {
                    stop: stop.clone(),
                    attempt: *attempt,
                    account: account.clone(),
                    session: *session,
                    cwd: cwd.clone(),
                    leftover: None,
                    seen: old.as_ref().is_some_and(|old| old.seen),
                    next: old.map_or(Next::StartFresh, |old| old.next),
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
                cli.next = if cli.seen {
                    Next::ResumeSession
                } else {
                    Next::LookForDelivery {
                        delivery: *delivery,
                    }
                }
            }
            CliFact::PromptSeen { delivery }
                if cli.next
                    == Next::LookForDelivery {
                        delivery: *delivery,
                    } =>
            {
                cli.seen = true;
                cli.next = Next::ResumeSession
            }
            CliFact::Unknown if !settled => cli.next = Next::AskPerson,
            CliFact::Starting { .. }
            | CliFact::PromptSending { .. }
            | CliFact::PromptSeen { .. }
            | CliFact::Cost { .. }
            | CliFact::Unknown => {}
        }
    }
    out
}

pub fn spent(
    dir: &std::path::Path,
    attempt: Uuid,
    began: &[(String, Status)],
) -> Result<BTreeMap<String, f64>, String> {
    if began.is_empty() {
        return Ok(BTreeMap::new());
    }
    let text = std::fs::read_to_string(journal_path(dir, attempt))
        .map_err(|e| format!("the journal of its CLIs cannot be read: {e}"))?;
    let records = decode(&text).map_err(|e| format!("the journal of its CLIs is damaged, {e}"))?;
    struct Cli<'a> {
        stop: &'a str,
        asked: bool,
        usd: Option<f64>,
    }
    let mut clis: BTreeMap<Uuid, Cli<'_>> = BTreeMap::new();
    for record in &records {
        if let CliFact::Starting { stop, .. } = &record.fact {
            let cli = Cli {
                stop,
                asked: false,
                usd: None,
            };
            clis.insert(record.cli, cli);
        } else if let Some(cli) = clis.get_mut(&record.cli) {
            match &record.fact {
                CliFact::PromptSending { .. } => cli.asked = true,
                CliFact::Cost { usd_micros } => cli.usd = Some(*usd_micros as f64 / 1e6),
                _ => {}
            }
        }
    }
    if let Some((stop, _)) = began.iter().find(|(stop, status)| {
        *status == Status::Completed && !clis.values().any(|cli| cli.stop == stop)
    }) {
        return Err(format!(
            "stop {stop} finished and the journal of its CLIs says nothing about it"
        ));
    }
    let mut by_stop = BTreeMap::new();
    for cli in clis.values() {
        match cli.usd {
            Some(usd) => *by_stop.entry(cli.stop.to_owned()).or_default() += usd,
            None if cli.asked => {
                return Err(format!(
                    "a CLI of stop {} worked and never reported a cost",
                    cli.stop
                ))
            }
            None => {}
        }
    }
    Ok(by_stop)
}

pub struct CliJournal {
    path: PathBuf,
    file: std::fs::File,
    seq: u64,
    len: u64,
}

pub fn journal_path(dir: &std::path::Path, attempt: Uuid) -> PathBuf {
    dir.join(format!("clis-{attempt}.jsonl"))
}

impl CliJournal {
    pub fn open(dir: &std::path::Path, attempt: Uuid) -> std::io::Result<Self> {
        use std::io::{Error, ErrorKind};
        let path = journal_path(dir, attempt);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path)?;
        let bytes = std::fs::read(&path)?;
        let len = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |end| end + 1);
        let text = String::from_utf8(bytes[..len].to_vec())
            .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
        let records = decode(&text).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
        if len as u64 != file.metadata()?.len() {
            file.set_len(len as u64)?;
            file.sync_all()?;
        }
        Ok(Self {
            path,
            file,
            seq: records.len() as u64,
            len: len as u64,
        })
    }

    pub fn records(&self) -> std::io::Result<Vec<CliRecord>> {
        let text = std::fs::read_to_string(&self.path)?;
        decode(&text).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn record(&mut self, cli: Uuid, fact: CliFact) -> std::io::Result<()> {
        use std::io::Write;
        let at_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let record = CliRecord {
            version: CLI_JOURNAL_VERSION,
            seq: self.seq + 1,
            at_unix_ms,
            cli,
            fact,
        };
        let line = encode(&record)?;
        let written = self
            .file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.sync_data());
        if let Err(e) = written {
            let _ = self.file.set_len(self.len);
            return Err(e);
        }
        self.seq += 1;
        self.len += line.len() as u64;
        Ok(())
    }
}
