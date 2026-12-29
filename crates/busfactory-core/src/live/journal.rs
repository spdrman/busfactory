use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::watch::CliEnd;
use crate::route::sched::Status;

pub const CLI_JOURNAL_VERSION: u32 = 1;
pub const KEPT_LIMIT: &str = "max_cost_usd";
pub const OTHER_COSTS: &str = "shift_costs";
pub const ASKED: &str = "asked";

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

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Spent {
    pub live: BTreeMap<String, f64>,
    pub live_unknown: Option<String>,
    pub other_usd: f64,
    pub other_unknown: Option<String>,
}

pub fn spent(dir: &std::path::Path, began: &[(String, Status)]) -> Spent {
    let mut spent = Spent::default();
    let mut headless: BTreeMap<&str, i64> = BTreeMap::new();
    let kept = std::fs::read_to_string(dir.join(OTHER_COSTS));
    match &kept {
        Ok(text) => {
            for line in text.lines() {
                let usd = |text: &str| text.parse().ok().filter(|usd: &f64| *usd >= 0.0);
                let (stop, cost) = match line.split_once(' ') {
                    Some((stop, ASKED)) => {
                        *headless.entry(stop).or_default() += 1;
                        continue;
                    }
                    Some((stop, cost)) => (Some(stop), usd(cost)),
                    None => (None, usd(line)),
                };
                match cost {
                    Some(usd) => spent.other_usd += usd,
                    None => spent.other_unknown = Some(format!("{OTHER_COSTS} is damaged")),
                }
                if let Some(stop) = stop {
                    *headless.entry(stop).or_default() -= 1;
                }
            }
            if let Some((stop, _)) = headless.iter().find(|(_, open)| **open > 0) {
                spent.other_unknown = Some(format!("stop {stop} worked and never reported a cost"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.join(KEPT_LIMIT).exists() => {}
        Err(e) => spent.other_unknown = Some(format!("{OTHER_COSTS} cannot be read: {e}")),
    }
    let began: Vec<&(String, Status)> = began
        .iter()
        .filter(|(stop, _)| !headless.contains_key(stop.as_str()))
        .collect();
    let unreadable = |e: std::io::Error| format!("the journal of its CLIs cannot be read: {e}");
    let mut clis: BTreeMap<Uuid, (String, bool, Option<f64>)> = BTreeMap::new();
    let journals = || -> Result<Vec<CliRecord>, String> {
        let mut all = Vec::new();
        let mut found = false;
        for entry in std::fs::read_dir(dir).map_err(unreadable)? {
            let path = entry.map_err(unreadable)?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with("clis-") && name.ends_with(".jsonl") {
                found = true;
                let text = std::fs::read_to_string(&path).map_err(unreadable)?;
                all.extend(
                    decode(&text)
                        .map_err(|e| format!("the journal of its CLIs is damaged, {e}"))?,
                );
            }
        }
        if !found && !began.is_empty() {
            return Err(unreadable(std::io::ErrorKind::NotFound.into()));
        }
        Ok(all)
    };
    let records = match journals() {
        Ok(records) => records,
        Err(why) => {
            spent.live_unknown = Some(why);
            return spent;
        }
    };
    for record in records {
        match record.fact {
            CliFact::Starting { stop, .. } => {
                clis.insert(record.cli, (stop, false, None));
            }
            CliFact::PromptSending { .. } => {
                clis.entry(record.cli)
                    .and_modify(|(_, asked, _)| *asked = true);
            }
            CliFact::Cost { usd_micros } => {
                let usd = Some(usd_micros as f64 / 1e6);
                clis.entry(record.cli)
                    .and_modify(|(_, _, cost)| *cost = usd);
            }
            _ => {}
        }
    }
    let unheard = began.iter().find(|(stop, status)| {
        *status == Status::Completed && !clis.values().any(|(of, _, _)| of == stop)
    });
    spent.live_unknown = unheard.map(|(stop, _)| {
        format!("stop {stop} finished and the journal of its CLIs says nothing about it")
    });
    for (stop, asked, cost) in clis.into_values() {
        match cost {
            Some(usd) => *spent.live.entry(stop).or_default() += usd,
            None if asked => {
                spent.live_unknown = Some(format!(
                    "a CLI of stop {stop} worked and never reported a cost"
                ));
            }
            None => {}
        }
    }
    spent
}

pub fn keep_cost(dir: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(dir.join(OTHER_COSTS))?;
    file.write_all(format!("{line}\n").as_bytes())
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
