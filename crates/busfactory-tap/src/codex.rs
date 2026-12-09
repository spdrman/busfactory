//! Codex CLI (#428). Discovery asks an app-server daemon that is already running, over its control
//! socket (WebSocket over a unix socket, JSON-RPC without the `jsonrpc` field, as the app-server
//! docs describe it). busfactory never starts the daemon and never subscribes to, resumes or
//! starts anything. Watching is Codex's `command` hooks posting to the same receiver as Claude
//! Code's. Steer and interrupt are written but the adapter refuses them: nobody has checked that a
//! second client can act on the thread a terminal is showing.

use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use busfactory_core::Redactor;
use busfactory_trace::view::clean;
use serde_json::{json, Value};

use crate::agents::Session;
use crate::client::{Client, Observe};
use crate::Env;

/// The hook events asked for: the ones the normaliser maps. No `PermissionRequest` and no `Stop`.
pub const EVENTS: &[&str] = &[
    "SessionStart",
    "PreToolUse",
    "PostToolUse",
    "SubagentStart",
    "SubagentStop",
];

const NO_VIEW: &str =
    "codex: no live view (the app-server daemon is not running; busfactory does not start it)";
const MAX_MESSAGE: usize = 4 << 20;
const MAX_THREADS: usize = 200;
/// The whole of one exchange with the daemon.
const DEADLINE: Duration = Duration::from_secs(10);

pub struct Codex {
    /// `CODEX_HOME`, else `~/.codex`.
    pub home: PathBuf,
}

impl Codex {
    pub fn home_from_env() -> Option<PathBuf> {
        let var = |k| std::env::var_os(k).filter(|v| !v.is_empty());
        var("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".codex")))
    }

    /// `turn/steer`: more input for the turn that is running. Not reachable from the adapter
    /// until the live check is done.
    pub fn turn_steer(&self, thread: &str, turn: &str, text: &str) -> Result<String, String> {
        let r = Rpc::open(&self.home)?.call(
            "turn/steer",
            json!({"threadId": thread, "expectedTurnId": turn,
                "input": [{"type": "text", "text": text}]}),
        )??;
        Ok(r["turnId"].as_str().unwrap_or_default().to_owned())
    }

    /// `turn/interrupt`, gated like `turn_steer`.
    pub fn turn_interrupt(&self, thread: &str, turn: &str) -> Result<(), String> {
        Rpc::open(&self.home)?.call(
            "turn/interrupt",
            json!({"threadId": thread, "turnId": turn}),
        )??;
        Ok(())
    }

    /// The loaded threads with their status. A change the daemon announces while it is being
    /// asked wins over the answer.
    fn threads(&self) -> Result<Vec<Session>, String> {
        let mut rpc = Rpc::open(&self.home)?;
        let mut ids: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let page = rpc.call("thread/loaded/list", params)??;
            let data = page["data"].as_array();
            if data.is_none_or(Vec::is_empty) {
                break;
            }
            ids.extend(
                data.into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|id| crate::tap::valid_id(id))
                    .map(str::to_owned),
            );
            cursor = page["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() || ids.len() >= MAX_THREADS {
                break;
            }
        }
        ids.truncate(MAX_THREADS);
        let mut out = Vec::new();
        for id in ids {
            // A thread that went away between the two calls is left out.
            let Ok(r) = rpc.call("thread/read", json!({"threadId": id}))? else {
                continue;
            };
            let t = &r["thread"];
            let text = |k: &str| t[k].as_str().map(str::to_owned);
            out.push(Session {
                job_id: None,
                // `preview` is the first prompt: message text, so it is not used as a name.
                name: text("name").unwrap_or_default(),
                cwd: text("cwd").unwrap_or_default(),
                kind: text("source").unwrap_or_else(|| "thread".into()),
                started_ms: t["createdAt"].as_i64().map(|s| s.saturating_mul(1000)),
                state: state_of(&t["status"]),
                pid: None,
                version: text("cliVersion"),
                socket: None,
                session_id: id,
            });
        }
        for (id, status) in rpc.changed {
            if let Some(s) = out.iter_mut().find(|s| s.session_id == id) {
                s.state = state_of(&status);
            }
        }
        Ok(out)
    }
}

fn state_of(status: &Value) -> String {
    let flag = |f: &str| {
        status["activeFlags"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == f))
    };
    match status["type"].as_str() {
        Some("idle") => "idle",
        Some("active") if flag("waitingOnApproval") => "approval",
        Some("active") if flag("waitingOnUserInput") => "waiting",
        Some("active") => "busy",
        Some("notLoaded") => "gone",
        Some("systemError") => "error",
        _ => "unknown",
    }
    .into()
}

impl Client for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn discover(&self) -> Option<Result<Vec<Session>, String>> {
        Some(self.threads())
    }

    fn observe(&self) -> Option<Observe> {
        Some(Observe {
            hooks_file: self.home.join("hooks.json"),
            events: EVENTS,
        })
    }

    fn send(
        &self,
        _env: &Env,
        _session: &Session,
        _text: &str,
        _redactor: &Redactor,
        _now_ms: i64,
        _confirm: &mut dyn FnMut(&str) -> bool,
    ) -> Option<Result<String, String>> {
        Some(Err("watch only: codex steer and interrupt are unverified (no live check yet that a second client can act on a terminal's thread), so nothing is sent".into()))
    }
}

/// The control socket, only when nobody else could have put it there. The daemon advertises it as
/// `<home>/app-server-control/app-server-control.sock`, which may be a link into a private
/// directory: both directories, the link and the socket have to be this user's, and neither
/// directory nor the socket writable by anyone else.
fn trusted_socket(home: &Path) -> Result<PathBuf, String> {
    let advertised = home.join("app-server-control/app-server-control.sock");
    let link = std::fs::symlink_metadata(&advertised).map_err(|_| NO_VIEW)?;
    let dir = advertised.parent().ok_or(NO_VIEW)?;
    let real = if link.file_type().is_symlink() {
        dir.join(std::fs::read_link(&advertised).map_err(|_| NO_VIEW)?)
    } else {
        advertised.clone()
    };
    let socket = std::fs::symlink_metadata(&real).map_err(|_| NO_VIEW)?;
    let me = rustix::process::getuid().as_raw();
    let private = |m: &std::fs::Metadata| m.uid() == me && m.mode() & 0o022 == 0;
    let dirs_ok = [Some(dir), real.parent()].into_iter().all(|d| {
        d.and_then(|d| std::fs::metadata(d).ok())
            .is_some_and(|m| private(&m))
    });
    if !dirs_ok || link.uid() != me || !socket.file_type().is_socket() || !private(&socket) {
        return Err("codex: the daemon's control socket is not trusted (it or its directory is not yours alone), so nothing is sent to it".into());
    }
    Ok(real)
}

/// One connection to the daemon.
struct Rpc {
    stream: UnixStream,
    until: Instant,
    next: u64,
    /// `thread/status/changed` notifications seen while waiting for answers.
    changed: Vec<(String, Value)>,
}

impl Rpc {
    fn open(home: &Path) -> Result<Self, String> {
        let stream = UnixStream::connect(trusted_socket(home)?).map_err(|_| NO_VIEW)?;
        let limit = Some(Duration::from_secs(3));
        stream
            .set_read_timeout(limit)
            .and_then(|()| stream.set_write_timeout(limit))
            .map_err(|e| format!("codex daemon: {e}"))?;
        let mut rpc = Self {
            stream,
            until: Instant::now() + DEADLINE,
            next: 0,
            changed: Vec::new(),
        };
        // The key only has to be 16 bytes of base64; there is no proxy to fool on a unix socket.
        rpc.write(b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: YnVzZmFjdG9yeS10YXAtMQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 8 << 10 {
                return Err("codex daemon: the upgrade answer is too long".into());
            }
            let mut b = [0u8; 1];
            rpc.fill(&mut b)?;
            head.push(b[0]);
        }
        if !head.starts_with(b"HTTP/1.1 101") {
            return Err("codex daemon: it did not accept the WebSocket upgrade".into());
        }
        rpc.call(
            "initialize",
            json!({"clientInfo": {"name": "busfactory", "title": "busfactory",
                "version": env!("CARGO_PKG_VERSION")}}),
        )??;
        rpc.frame(
            1,
            json!({"method": "initialized", "params": {}})
                .to_string()
                .as_bytes(),
        )?;
        Ok(rpc)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream
            .write_all(bytes)
            .map_err(|e| format!("codex daemon: {e}"))
    }

    /// `read_exact` under the whole exchange's deadline, so a drip of bytes cannot hold it.
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), String> {
        let mut at = 0;
        while at < buf.len() {
            if Instant::now() > self.until {
                return Err("codex daemon: no answer in time".into());
            }
            match self.stream.read(&mut buf[at..]) {
                Ok(0) => return Err("codex daemon: it closed the connection".into()),
                Ok(n) => at += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("codex daemon: {e}")),
            }
        }
        Ok(())
    }

    /// One final, masked frame, as a client has to send it.
    fn frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut f = vec![0x80 | opcode];
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= usize::from(u16::MAX) => {
                f.push(0x80 | 126);
                f.extend((n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend((n as u64).to_be_bytes());
            }
        }
        let key = uuid::Uuid::new_v4().into_bytes();
        f.extend(&key[..4]);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        self.write(&f)
    }

    /// The next JSON message; pings are answered on the way.
    fn message(&mut self) -> Result<Value, String> {
        let mut text = Vec::new();
        loop {
            let mut h = [0u8; 2];
            self.fill(&mut h)?;
            let len = match h[1] & 0x7f {
                126 => {
                    let mut b = [0u8; 2];
                    self.fill(&mut b)?;
                    u64::from(u16::from_be_bytes(b))
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.fill(&mut b)?;
                    u64::from_be_bytes(b)
                }
                n => u64::from(n),
            };
            if h[1] & 0x80 != 0 || len > (MAX_MESSAGE - text.len()) as u64 {
                return Err("codex daemon: a frame it should not send".into());
            }
            let mut payload = vec![0u8; len as usize];
            self.fill(&mut payload)?;
            match h[0] & 0x0f {
                0 | 1 => {
                    text.extend(payload);
                    if h[0] & 0x80 != 0 {
                        return serde_json::from_slice(&text)
                            .map_err(|e| format!("codex daemon: not JSON: {e}"));
                    }
                }
                8 => return Err("codex daemon: it closed the connection".into()),
                9 => self.frame(10, &payload)?,
                _ => {}
            }
        }
    }

    /// One request. The outer error is the connection's, the inner one the daemon's answer. A
    /// request of the daemon's own (an approval, say) is never answered.
    fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, String>, String> {
        self.next += 1;
        let id = self.next;
        let request = json!({"method": method, "id": id, "params": params});
        self.frame(1, request.to_string().as_bytes())?;
        loop {
            let mut v = self.message()?;
            if let Some(m) = v["method"].as_str() {
                if m == "thread/status/changed" && self.changed.len() < MAX_THREADS {
                    if let Some(t) = v["params"]["threadId"].as_str() {
                        self.changed
                            .push((t.to_owned(), v["params"]["status"].clone()));
                    }
                }
                continue;
            }
            if v["id"].as_u64() != Some(id) {
                continue;
            }
            return Ok(match v.get("error") {
                Some(e) => Err(format!(
                    "codex daemon refused {method}: {}",
                    clean(e["message"].as_str().unwrap_or("no reason given"), 200)
                )),
                None => Ok(v["result"].take()),
            });
        }
    }
}
