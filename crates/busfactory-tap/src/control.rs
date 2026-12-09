//! Send guidance to a tapped Claude Code session (#348 phase 2, #373).
//!
//! The one path is the inbox socket the vendor documents for "a script or hook to post into a
//! session". It needs both ends to agree: I confirm each send at the keyboard, and the session's
//! own `crossSessionInbound` setting (read, never changed) must not be `refuse`. Nothing here
//! answers a permission prompt, edits a setting, types a key or resumes a session id.
//!
//! Every send is audited as a row with the client, the session id, the action, `via: "tap"` and a
//! hash of the redacted text, never the text itself.

use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use busfactory_core::Redactor;
use serde_json::{json, Value};

use crate::agents::Session;
use crate::Env;

/// The most text one send may carry.
pub const MAX_TEXT: usize = 8 << 10;

/// What a session's `crossSessionInbound` says about messages from another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inbound {
    Unset,
    Accept,
    Hold,
    Refuse,
}

impl Inbound {
    /// How strict it is; a project or local value may only raise this.
    fn rank(self) -> u8 {
        match self {
            Self::Unset | Self::Accept => 0,
            Self::Hold => 1,
            Self::Refuse => 2,
        }
    }
}

const MAX_SETTINGS: u64 = 1 << 20;

/// The value a settings object holds, if it holds the key. An unrecognised value is not guessed
/// at: `unknown` is what to use for it.
fn value_in(v: &Value, unknown: Inbound) -> Option<Inbound> {
    let raw = v.get("crossSessionInbound")?;
    Some(match raw.as_str() {
        Some("accept") => Inbound::Accept,
        Some("hold") => Inbound::Hold,
        Some("refuse") => Inbound::Refuse,
        _ => unknown,
    })
}

/// One of the user's own settings files. One that cannot be read says nothing.
fn read_value(path: &Path) -> Option<Inbound> {
    let buf = crate::read_own(path, MAX_SETTINGS)?;
    value_in(&serde_json::from_slice(&buf).ok()?, Inbound::Hold)
}

/// The managed settings fail closed: only a file that is not there says nothing. One that is
/// there but cannot be read (no permission, a link, not a file, over 1 MiB, not a JSON object)
/// might say `refuse`, so it counts as that.
fn read_managed(path: &Path) -> Option<Inbound> {
    // Managed settings are usually owned by root, so no ownership check; no link either.
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path);
    let f = match opened {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(Inbound::Refuse),
    };
    let mut buf = Vec::new();
    let read = f.metadata().is_ok_and(|m| m.is_file())
        && f.take(MAX_SETTINGS + 1).read_to_end(&mut buf).is_ok()
        && buf.len() as u64 <= MAX_SETTINGS;
    match serde_json::from_slice::<Value>(&buf) {
        Ok(v) if read && v.is_object() => value_in(&v, Inbound::Refuse),
        _ => Some(Inbound::Refuse),
    }
}

/// Where the vendor puts managed settings on this OS.
pub fn managed_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json")
    } else {
        PathBuf::from("/etc/claude-code/managed-settings.json")
    }
}

/// `crossSessionInbound` with the vendor's precedence: managed settings win over the user's, and
/// a project or local value counts only when it is stricter than what is already in force (so a
/// repository can never loosen what the user or the administrator set). An unrecognised value
/// holds in user, project and local settings and refuses in managed settings, and so does a
/// managed file that exists and cannot be read.
pub fn inbound(config: &Path, project: &Path, managed: Option<&Path>) -> Inbound {
    let managed = managed.and_then(read_managed);
    let user = read_value(&config.join("settings.json"));
    let mut now = managed.or(user).unwrap_or(Inbound::Unset);
    for f in ["settings.json", "settings.local.json"] {
        let p = project.join(".claude").join(f);
        if let Some(v) = read_value(&p) {
            if v.rank() > now.rank() {
                now = v;
            }
        }
    }
    now
}

/// The inbox socket, only when it is a socket (not a link to one) of this user that nobody else
/// can write to, in a directory of this user that nobody else can write to (so nobody else can
/// swap the socket).
fn trusted_socket(p: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(p).map_err(|e| format!("inbox socket: {e}"))?;
    if !m.file_type().is_socket() {
        return Err("inbox socket path is not a socket (links are not followed)".into());
    }
    if m.uid() != rustix::process::getuid().as_raw() {
        return Err("inbox socket belongs to another user".into());
    }
    if m.mode() & 0o022 != 0 {
        return Err(
            "inbox socket is group or world writable, so other users could write to it".into(),
        );
    }
    let parent = p
        .parent()
        .ok_or_else(|| "inbox socket has no directory".to_string())?;
    let d =
        std::fs::symlink_metadata(parent).map_err(|e| format!("inbox socket directory: {e}"))?;
    if !d.is_dir() || d.uid() != rustix::process::getuid().as_raw() || d.mode() & 0o022 != 0 {
        return Err(
            "inbox socket directory is not a directory of yours that only you can write to".into(),
        );
    }
    Ok(())
}

/// `text` trimmed, when it is something to send: no character a terminal would interpret (ESC,
/// CR, C1, bidi, zero-width; newlines are fine), so what the operator sees at the prompt is
/// exactly what leaves, not empty, and at most `MAX_TEXT`.
pub(crate) fn plain_text(text: &str) -> Result<&str, String> {
    if text.chars().any(|c| {
        c != '\n' && {
            let mut b = [0u8; 4];
            let one: &str = c.encode_utf8(&mut b);
            busfactory_trace::view::clean(one, 1) != one
        }
    }) {
        return Err("the text has control characters a terminal would interpret (escape, carriage return, bidi and the like); remove them".into());
    }
    let text = text.trim();
    if text.is_empty() {
        return Err("nothing to send".into());
    }
    if text.len() > MAX_TEXT {
        return Err("the text is capped at 8 KiB".into());
    }
    Ok(text)
}

/// The control state directory (locks and the audit log), made owner-only.
pub(crate) fn control_dir(env: &Env) -> Result<PathBuf, String> {
    let dir = env.state.join("taps").join("control");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("control dir: {e}"))?;
    Ok(dir)
}

/// An exclusive `flock` on the control directory's guard file, held until the file is dropped.
fn guard(dir: &Path) -> Result<std::fs::File, String> {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(".guard"))
        .map_err(|e| format!("control lock: {e}"))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("control lock: {e}"))?;
    Ok(f)
}

/// Refuses an eleventh send inside a minute, counted from the audit rows of every session.
fn under_rate(audit: &Path, now_ms: i64) -> Result<(), String> {
    let sent = std::fs::read_to_string(audit)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["via"] == "tap" && v["outcome"] == "sent")
        .filter_map(|v| v["ts_ms"].as_i64())
        // A row stamped a moment after this caller read its clock still counts.
        .filter(|t| *t > now_ms - 60_000 && *t <= now_ms + 60_000)
        .count();
    if sent >= 10 {
        return Err("more than 10 a minute: wait a little before sending again".into());
    }
    Ok(())
}

/// Takes the one-controller lock for the session: a file holding this process's pid. The check
/// and the takeover of a dead holder's lock run under an exclusive `flock` on a guard file, so
/// two callers cannot both take over, and nobody reads a pid that is half written.
fn lock(dir: &Path, path: &Path) -> Result<(), String> {
    let _guard = guard(dir)?;
    let held = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    if held.is_some_and(|p| p != std::process::id() && crate::agents::alive(p)) {
        return Err("another controller already holds this session".into());
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| writeln!(f, "{}", std::process::id()))
        .map_err(|e| format!("control lock: {e}"))
    // `_guard` closes here and releases the flock.
}

pub(crate) fn audit_append(path: &Path, row: &Value) -> Result<(), String> {
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("audit log: {e}"))?;
    writeln!(f, "{row}").map_err(|e| format!("audit log: {e}"))
}

/// Sends `text` to the session's inbox socket after `confirm` says yes to the exact text that
/// will leave (redacted). `managed` overrides where managed settings are read from.
///
/// Returns what happened in words: `sent`, and always `delivery unknown`, because the socket
/// gives no receipt.
pub fn send(
    env: &Env,
    session: &Session,
    text: &str,
    redactor: &Redactor,
    managed: Option<&Path>,
    now_ms: i64,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<String, String> {
    if session.state == "gone" {
        return Err("that session is gone; there is nothing to send to".into());
    }
    let Some(sock) = session.socket.as_deref() else {
        return Err(
            "no inbox socket is known for this session (the session list did not carry one)".into(),
        );
    };
    if !crate::tap::valid_id(&session.session_id) {
        return Err("not a plain session id".into());
    }
    let text = plain_text(text)?;
    let project = Path::new(&session.cwd);
    let default_managed = managed_path();
    let setting = inbound(
        &env.config,
        if project.is_absolute() {
            project
        } else {
            Path::new("/nonexistent")
        },
        Some(managed.unwrap_or(&default_managed)),
    );
    if setting == Inbound::Refuse {
        return Err("the session's crossSessionInbound is `refuse` (managed settings that cannot be read count as that), so nothing is sent; busfactory never changes that setting".into());
    }
    trusted_socket(sock)?;

    let dir = control_dir(env)?;
    let audit = dir.join("audit.jsonl");
    let lock_path = dir.join(format!("{}.lock", session.session_id));
    lock(&dir, &lock_path)?;
    // The lock is released on every exit from this block.
    let result = (|| -> Result<String, String> {
        // A first count, so nobody is asked to confirm something that cannot go.
        under_rate(&audit, now_ms)?;
        let clean = redactor.redact(text);
        let message = format!(
            "[busfactory] guidance sent from busfactory by the person at the keyboard, not a permission answer: {clean}"
        );
        let prompt = format!(
            "send to {} ({}):\n{message}",
            busfactory_trace::view::clean(&session.name, 40),
            busfactory_trace::view::clean(&session.session_id, 8)
        );
        if !confirm(&prompt) {
            return Err("not confirmed, nothing sent".into());
        }
        let row = |outcome: &str| {
            json!({
                "ts_ms": now_ms, "via": "tap", "client": "claude", "session": session.session_id,
                "action": "guidance", "outcome": outcome,
                "sha256": busfactory_trace::sha256_hex(clean.as_bytes()),
            })
        };
        // The count and the new row are one step under the control directory's lock, so two
        // sessions sent to at once cannot both take the last slot. It is taken only after the
        // yes, never while a person is deciding.
        let _guard = guard(&dir)?;
        under_rate(&audit, now_ms)?;
        // Checked again: the socket may have changed while I was reading the prompt.
        trusted_socket(sock)?;
        let wrote = (|| -> std::io::Result<()> {
            let mut c = UnixStream::connect(sock)?;
            // Whoever is listening has to be this user too, whatever the file system said.
            let probe = c.try_clone()?;
            probe.set_nonblocking(true)?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()?;
            let peer = {
                let _in = rt.enter();
                tokio::net::UnixStream::from_std(probe)?.peer_cred()?
            };
            if peer.uid() != rustix::process::getuid().as_raw() {
                return Err(std::io::Error::other(
                    "the process listening on it belongs to another user",
                ));
            }
            c.set_nonblocking(false)?;
            c.set_write_timeout(Some(Duration::from_secs(3)))?;
            let line = format!("{}\n", json!({"text": message}));
            c.write_all(line.as_bytes())?;
            c.flush()
        })();
        if let Err(e) = wrote {
            let _ = audit_append(&audit, &row("failed"));
            return Err(format!("could not write to the inbox socket: {e}"));
        }
        audit_append(&audit, &row("sent"))?;
        let mut out = String::from(
            "sent; delivery unknown (the socket gives no receipt, and busfactory shows it as delivered only if a later event proves it)",
        );
        if setting == Inbound::Hold {
            out.push_str("\nheld by the session, approve it there");
        }
        Ok(out)
    })();
    let _ = std::fs::remove_file(&lock_path);
    result
}

/// The control section of the tap view: what can be done to this session and what never can.
pub fn status_lines(session: &Session, setting: Inbound) -> String {
    let never = "busfactory never answers a permission prompt, changes a setting or types a key";
    if session.socket.is_none() || setting == Inbound::Refuse {
        let why = if setting == Inbound::Refuse {
            "the session refuses inbound messages (crossSessionInbound)"
        } else {
            "no inbox socket is known for this session"
        };
        return format!("control: watch only ({why}); {never}\n");
    }
    let held = if setting == Inbound::Hold {
        " (the session holds them, approve there)"
    } else {
        ""
    };
    format!(
        "control: send guidance{held} with `busfactory sessions send <session> <text>`, confirmed each time; change the plan: guidance that asks for it; cancel: not available for this client; or work on a copy with `busfactory sessions fork <session> <text>`; {never}\n"
    )
}
