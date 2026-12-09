//! The other clients (#348 phase 3b): Gemini CLI, Antigravity, Kimi Code, Copilot CLI, Cursor Agent
//! and Qwen Code. All of them are watch only at most: none documents a way into a session that a
//! terminal already has open, so none of them implements `Client::send`.
//!
//! * Gemini: `gemini --list-sessions` (the saved sessions of this project), `command` hooks.
//! * Kimi Code: `session_index.jsonl` and the names under `locks/sessions/`, `[[hooks]]`.
//! * Qwen Code: `qwen sessions list --json`, list only.
//! * Antigravity, Copilot, Cursor: nothing documented that works without a terminal.
//!
//! A session's title or first prompt is message text, so it is never used as a name.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agents::Session;
use crate::client::{Client, Observe};
use crate::{hooks, tap};

const MAX_OUTPUT: u64 = 1 << 20;
const MAX_SESSIONS: usize = 20;
const GEMINI_EVENTS: &[&str] = &["SessionStart", "BeforeTool", "AfterTool"];
const BEGIN: &str = "# >>> busfactory tap hooks >>>";
const END: &str = "# <<< busfactory tap hooks <<<";

/// Runs a client's list command: the program and its arguments, stdout back. Passed in so a test
/// never needs the CLI.
pub type Run = fn(&str, &[&str]) -> Result<Vec<u8>, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gemini,
    Antigravity,
    Kimi,
    Copilot,
    Cursor,
    Qwen,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Gemini,
        Kind::Antigravity,
        Kind::Kimi,
        Kind::Copilot,
        Kind::Cursor,
        Kind::Qwen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Gemini => "gemini",
            Kind::Antigravity => "antigravity",
            Kind::Kimi => "kimi",
            Kind::Copilot => "copilot",
            Kind::Cursor => "cursor",
            Kind::Qwen => "qwen",
        }
    }

    /// Where this client keeps its config, for the two that have hooks.
    pub fn home(self) -> Option<PathBuf> {
        let var = |k| std::env::var_os(k).filter(|v| !v.is_empty());
        if self == Kind::Kimi {
            if let Some(dir) = var("KIMI_CODE_HOME") {
                return Some(dir.into());
            }
        }
        let dir = match self {
            Kind::Kimi => ".kimi-code".to_owned(),
            k => format!(".{}", k.name()),
        };
        var("HOME").map(|h| PathBuf::from(h).join(dir))
    }

    fn program(self) -> &'static str {
        match self {
            Kind::Antigravity => "agy",
            Kind::Cursor => "cursor-agent",
            k => k.name(),
        }
    }

    /// What every row and tap view of this client says about getting in.
    pub fn watch_only(self) -> &'static str {
        match self {
            Kind::Gemini => "watch only: gemini has no documented way in",
            Kind::Antigravity => "watch only: antigravity has no documented way in",
            Kind::Kimi => "watch only: kimi has no documented way in",
            Kind::Copilot => "watch only: copilot has no documented way in",
            Kind::Cursor => "watch only: cursor has no documented way in",
            Kind::Qwen => "watch only: qwen has no documented way in",
        }
    }

    /// Why there is no list, for the clients that have none.
    pub fn no_list(self) -> Option<&'static str> {
        match self {
            Kind::Antigravity => Some("it documents no way to list or watch its sessions"),
            Kind::Copilot => {
                Some("its session picker needs a terminal and nothing else is documented")
            }
            Kind::Cursor => {
                Some("`cursor-agent ls` needs a terminal and nothing else is documented")
            }
            Kind::Gemini | Kind::Kimi | Kind::Qwen => None,
        }
    }
}

/// One of these clients on this machine.
#[derive(Clone, Debug)]
pub struct Other {
    pub kind: Kind,
    /// `~/.gemini`, `KIMI_CODE_HOME` or `~/.kimi-code`; unused for the rest.
    pub home: PathBuf,
    pub run: Run,
}

impl Other {
    /// The clients that are installed: their program is on `PATH`, or, for Kimi, its data
    /// directory exists.
    pub fn from_env() -> Vec<Other> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Kind::ALL
            .into_iter()
            .filter_map(|kind| {
                let home = kind.home()?;
                let installed = std::env::split_paths(&path)
                    .any(|d| d.join(kind.program()).is_file())
                    || (kind == Kind::Kimi && home.is_dir());
                installed.then_some(Other {
                    kind,
                    home,
                    run: run_list,
                })
            })
            .collect()
    }
}

impl Client for Other {
    fn name(&self) -> &'static str {
        self.kind.name()
    }

    fn discover(&self) -> Option<Result<Vec<Session>, String>> {
        match self.kind {
            Kind::Gemini => {
                Some((self.run)("gemini", &["--list-sessions"]).and_then(|out| parse_gemini(&out)))
            }
            Kind::Qwen => Some(
                (self.run)("qwen", &["sessions", "list", "--json"])
                    .and_then(|out| parse_qwen(&out)),
            ),
            Kind::Kimi => Some(kimi_sessions(&self.home)),
            Kind::Antigravity | Kind::Copilot | Kind::Cursor => None,
        }
    }

    fn observe(&self) -> Option<Observe> {
        let (file, events) = match self.kind {
            Kind::Gemini => ("settings.json", GEMINI_EVENTS),
            Kind::Kimi => ("config.toml", hooks::EVENTS),
            _ => return None,
        };
        Some(Observe {
            hooks_file: self.home.join(file),
            events,
        })
    }
}

fn saved(id: &str, name: &str, cwd: &str, state: &str) -> Session {
    Session {
        session_id: id.to_owned(),
        job_id: None,
        name: name.to_owned(),
        cwd: cwd.to_owned(),
        kind: "saved".into(),
        started_ms: None,
        state: state.into(),
        pid: None,
        version: None,
        socket: None,
    }
}

/// The rows of `gemini --list-sessions`: `  1. <title> (<ago>) [<id>]`. The title is the first
/// prompt, so only the id is kept.
fn parse_gemini(out: &[u8]) -> Result<Vec<Session>, String> {
    let text = String::from_utf8_lossy(out);
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let list: Vec<Session> = text
        .lines()
        .filter_map(|l| {
            let (n, rest) = l.trim().split_once(". ")?;
            n.parse::<u32>().ok()?;
            let (_, id) = rest.strip_suffix(']')?.rsplit_once('[')?;
            tap::valid_id(id).then(|| saved(id, "", &cwd, "unknown"))
        })
        .take(MAX_SESSIONS)
        .collect();
    if list.is_empty() && !text.contains("sessions found") {
        return Err(
            "gemini: `gemini --list-sessions` printed something busfactory does not read".into(),
        );
    }
    Ok(list)
}

/// `qwen sessions list --json`: one object a line.
fn parse_qwen(out: &[u8]) -> Result<Vec<Session>, String> {
    String::from_utf8_lossy(out)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(MAX_SESSIONS)
        .map(|l| {
            let v: Value = serde_json::from_str(l)
                .map_err(|_| "qwen: `qwen sessions list --json` did not print JSON lines")?;
            let text = |k: &str| v[k].as_str().unwrap_or_default();
            Ok(tap::valid_id(text("sessionId")).then(|| {
                saved(
                    text("sessionId"),
                    text("customTitle"),
                    text("cwd"),
                    "unknown",
                )
            }))
        })
        .filter_map(Result::transpose)
        .collect()
}

/// The newest sessions of `session_index.jsonl`. A session whose id names something under
/// `locks/sessions/` has a client writing it and is listed first. Nothing else of a session is
/// opened, and nothing under `credentials/` ever.
fn kimi_sessions(home: &Path) -> Result<Vec<Session>, String> {
    let index = home.join("session_index.jsonl");
    if std::fs::symlink_metadata(&index).is_err() {
        return Ok(Vec::new());
    }
    let unreadable = || "kimi: session_index.jsonl is not a plain file of yours".to_owned();
    let mut file = crate::open_own(&index, u64::MAX).ok_or_else(unreadable)?;
    // A long history: only its end is read.
    let len = file.metadata().map_err(|_| unreadable())?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(MAX_OUTPUT)))
        .map_err(|_| unreadable())?;
    let mut tail = Vec::new();
    file.take(MAX_OUTPUT)
        .read_to_end(&mut tail)
        .map_err(|_| unreadable())?;
    let locks: Vec<String> = std::fs::read_dir(home.join("locks/sessions"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let mut list: Vec<Session> = Vec::new();
    // Newest last in the file, and a later line for the same id wins.
    for line in String::from_utf8_lossy(&tail).lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(id) = v["sessionId"].as_str().filter(|id| tap::valid_id(id)) else {
            continue;
        };
        if list.iter().any(|s| s.session_id == id) {
            continue;
        }
        let locked = locks.iter().any(|n| n.split('.').next() == Some(id));
        let state = if locked { "locked" } else { "unknown" };
        list.push(saved(
            id,
            "",
            v["workDir"].as_str().unwrap_or_default(),
            state,
        ));
    }
    list.sort_by_key(|s| s.state != "locked");
    list.truncate(MAX_SESSIONS);
    Ok(list)
}

/// A list command, ten seconds and a megabyte at most.
fn run_list(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let what = format!("`{program} {}`", args.join(" "));
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {what}: {e}"))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_OUTPUT + 1).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let out = rx.recv_timeout(Duration::from_secs(10));
    if !matches!(&out, Ok(b) if b.len() as u64 <= MAX_OUTPUT) {
        let _ = child.kill();
    }
    // Closing stdout is not exiting, so the wait has the same deadline.
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{what} took more than 10 seconds"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = out.map_err(|_| format!("{what} took more than 10 seconds"))?;
    if out.len() as u64 > MAX_OUTPUT {
        return Err(format!("{what} printed more than 1 MiB"));
    }
    if !status.success() {
        return Err(format!("{what} exited with {status}"));
    }
    Ok(out)
}

/// Kimi's `config.toml` with the hooks in (`Some`) or out (`None`): one marked block of `[[hooks]]`
/// tables at the end, so taking it out gives the file back byte for byte. `None`: nothing changes.
pub(crate) fn edit_toml(
    text: &str,
    command: Option<&str>,
    events: &[&str],
) -> Result<Option<String>, String> {
    let mut base = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        match line.trim_end() {
            BEGIN => inside = true,
            END if inside => inside = false,
            _ if !inside => base.push_str(line),
            _ => {}
        }
    }
    if inside {
        return Err("the busfactory block has no end marker; busfactory will not edit it".into());
    }
    if let Some(command) = command {
        let taken = base.lines().map(str::trim_start).any(|l| {
            l.starts_with("[hooks]")
                || l.starts_with("[hooks.")
                || l.strip_prefix("hooks")
                    .is_some_and(|r| r.trim_start().starts_with('='))
        });
        if taken {
            return Err("`hooks` is already set another way; busfactory will not edit it".into());
        }
        if !base.is_empty() && !base.ends_with('\n') {
            base.push('\n');
        }
        // A JSON string is a TOML basic string.
        let command = json!(command).to_string();
        base.push_str(&format!("{BEGIN}\n"));
        for event in events {
            base.push_str(&format!(
                "[[hooks]]\nevent = \"{event}\"\ncommand = {command}\ntimeout = 5\n"
            ));
        }
        base.push_str(&format!("{END}\n"));
    }
    Ok((base != text).then_some(base))
}

/// Tool calls waiting for their end, for a client that sends no call id.
#[derive(Default)]
pub(crate) struct Pairs {
    next: u32,
    open: HashMap<String, Vec<u32>>,
}

impl Pairs {
    /// A hook payload of `client` in the names the normaliser reads (Claude Code's). Gemini has no
    /// call id, so a start and an end are paired by the tool and its input: busfactory's guess.
    pub(crate) fn translate(&mut self, client: &str, v: &mut Value) {
        if client == "kimi" && v.get("tool_use_id").is_none() {
            if let Some(id) = v.get("tool_call_id").cloned() {
                v["tool_use_id"] = id;
            }
        }
        if client != "gemini" {
            return;
        }
        let before = match v["hook_event_name"].as_str() {
            Some("BeforeTool") => true,
            Some("AfterTool") => false,
            _ => return,
        };
        let call = format!("{}\n{}", v["tool_name"], v["tool_input"]);
        let key = busfactory_trace::sha256_hex(call.as_bytes())[..16].to_owned();
        let waiting = (!before)
            .then(|| self.open.get_mut(&key).and_then(Vec::pop))
            .flatten();
        let n = waiting.unwrap_or_else(|| {
            self.next += 1;
            self.next
        });
        if before && self.next <= 10_000 {
            self.open.entry(key.clone()).or_default().push(n);
        }
        v["tool_use_id"] = json!(format!("paired-{key}-{n}"));
        v["hook_event_name"] = json!(if before {
            "PreToolUse"
        } else if v
            .pointer("/tool_response/error")
            .is_some_and(|e| !e.is_null())
        {
            "PostToolUseFailure"
        } else {
            "PostToolUse"
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_list_command_that_closes_stdout_and_keeps_running_is_killed_318() {
        let started = Instant::now();
        let got = run_list("sh", &["-c", "exec >&-; exec sleep 60"]);
        let waited = started.elapsed();
        assert!(
            waited < Duration::from_secs(30),
            "waited {waited:?}: {got:?}"
        );
        let err = got.unwrap_err();
        assert!(err.contains("more than 10 seconds"), "{err}");
    }
}
