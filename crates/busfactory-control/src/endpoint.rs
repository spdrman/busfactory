//! The session's end: the socket, its token and info files, and what a connection has to pass.

use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::Redactor;
use busfactory_mcp::RateLimiter;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

use crate::{
    check_private, client_name, file, private_dir, uid, valid_id, CHANGES_PER_MINUTE,
    LINES_PER_MINUTE, LINE_MAX, PENDING_MAX,
};

/// How long a new connection has to say `hello`.
const HELLO_WITHIN: Duration = Duration::from_secs(5);
/// How long the session has to answer a call.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// How long a client may say nothing before it gives up the session for the next one.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// The session's end of the control socket. Dropping it closes the socket and removes its three
/// files.
pub struct Endpoint {
    dir: PathBuf,
    id: String,
    token: String,
    /// The user a peer has to be.
    pub(crate) uid: u32,
    /// How long a client may stay silent before its connection is closed.
    pub(crate) idle: Duration,
    /// Closes the connection of the client whose name is sent (#474).
    kick: tokio::sync::broadcast::Sender<String>,
    /// The device and inode of the socket this endpoint made: only that file is ever removed.
    made: (u64, u64),
    listener: Option<std::os::unix::net::UnixListener>,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// Removes the files of sessions that are gone: a socket nobody listens on (the session died
/// without cleaning up), and a token or info file without a socket.
fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let (Some(stem), Some(ext)) = (
            path.file_stem().and_then(|s| s.to_str()),
            path.extension().and_then(|e| e.to_str()),
        ) else {
            continue;
        };
        if !valid_id(stem) {
            continue;
        }
        let sock = file(dir, stem, "sock");
        let gone = match ext {
            "sock" => StdStream::connect(&sock).is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                )
            }),
            "token" | "json" => !sock.exists(),
            _ => false,
        };
        if gone {
            for ext in ["sock", "token", "json"] {
                let _ = std::fs::remove_file(file(dir, stem, ext));
            }
        }
    }
}

/// A new file, 0600 from the moment it exists.
fn write_new(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())
}

impl Endpoint {
    /// Opens the socket of session `id` in `dir` (a private directory, see `private_dir`) and
    /// writes its token and `info` next to it. The socket is not served until `serve`. A live
    /// session with the same id is `AddrInUse`; a dead one's files are replaced.
    pub fn open(dir: &Path, id: &str, info: &Value) -> io::Result<Self> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a session id is letters and digits",
            ));
        }
        private_dir(dir)?;
        sweep(dir);
        let sock = file(dir, id, "sock");
        if sock.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("session {id} is already live"),
            ));
        }
        // Bound and listening under a name the sweep ignores, then linked to its real name, which
        // fails if the name is taken: a session sweeping at the same moment never sees a socket
        // that is bound but not yet listening, and never one of ours that is half made.
        let nonce: String = rand::random::<[u8; 8]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let fresh = dir.join(format!("{id}.{nonce}.tmp"));
        let listener = std::os::unix::net::UnixListener::bind(&fresh)?;
        let linked = std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o600))
            .and_then(|()| std::fs::hard_link(&fresh, &sock));
        let _ = std::fs::remove_file(&fresh);
        linked.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("session {id} is already live"),
            ),
            _ => e,
        })?;
        let meta = std::fs::symlink_metadata(&sock)?;
        listener.set_nonblocking(true)?;
        let token: String = rand::random::<[u8; 32]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let ep = Self {
            dir: dir.to_owned(),
            id: id.to_owned(),
            token,
            uid: uid(),
            idle: IDLE,
            kick: tokio::sync::broadcast::channel(16).0,
            made: (meta.dev(), meta.ino()),
            listener: Some(listener),
            task: None,
        };
        // A stale token or info file of a dead session with this id went in the sweep.
        write_new(&ep.token_file(), &ep.token)?;
        write_new(&ep.info_file(), &info.to_string())?;
        Ok(ep)
    }

    /// Closes the connection of the client with this name when sent.
    pub fn kick_handle(&self) -> tokio::sync::broadcast::Sender<String> {
        self.kick.clone()
    }

    pub fn socket(&self) -> PathBuf {
        file(&self.dir, &self.id, "sock")
    }

    pub fn token_file(&self) -> PathBuf {
        file(&self.dir, &self.id, "token")
    }

    pub fn info_file(&self) -> PathBuf {
        file(&self.dir, &self.id, "json")
    }

    /// Starts taking connections on the current tokio runtime. What a client asks goes to `tx`,
    /// and every answer goes through `redactor` before it is written back.
    pub fn serve(&mut self, tx: mpsc::Sender<Remote>, redactor: Redactor) -> io::Result<()> {
        let std = self
            .listener
            .take()
            .ok_or_else(|| io::Error::other("the endpoint is already served"))?;
        let listener = UnixListener::from_std(std)?;
        let now = Instant::now();
        let shared = Arc::new(Shared {
            id: self.id.clone(),
            token: self.token.clone(),
            uid: self.uid,
            idle: self.idle,
            kick: self.kick.clone(),
            conns: Mutex::new(Conns::default()),
            pending: AtomicUsize::new(0),
            // The session's limit for the changes that take the controller slot, not a connection's:
            // reconnecting does not refill it. The lines a minute are each connection's own.
            changes: Mutex::new(RateLimiter::new(CHANGES_PER_MINUTE, now)),
            tx,
            redactor,
        });
        self.task = Some(tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        // Connections that have not said hello yet are capped, so silent ones
                        // cannot run the session out of file descriptors.
                        if shared.pending.fetch_add(1, Ordering::SeqCst) >= PENDING_MAX {
                            shared.pending.fetch_sub(1, Ordering::SeqCst);
                            tokio::spawn(async move {
                                let (_, mut w) = stream.into_split();
                                let _ = say(&mut w, &json!({"ok": false, "error": "busy: too many connections waiting to say hello"})).await;
                            });
                            continue;
                        }
                        tokio::spawn(connection(shared.clone(), stream));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        }));
        Ok(())
    }
}

/// The token stays out of any debug print.
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("dir", &self.dir)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        // Only in a directory that is still ours, and only when the socket at our name is still
        // the one this endpoint made: a session with the same id that started after a sweep
        // keeps its files. A removal that fails leaves a stale file the next session sweeps.
        let ours =
            std::fs::symlink_metadata(self.socket()).is_ok_and(|m| (m.dev(), m.ino()) == self.made);
        if ours && check_private(&self.dir).is_ok() {
            for path in [self.socket(), self.token_file(), self.info_file()] {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

struct Shared {
    id: String,
    token: String,
    uid: u32,
    idle: Duration,
    kick: tokio::sync::broadcast::Sender<String>,
    /// Who is connected and who controls.
    conns: Mutex<Conns>,
    /// Connections that have not said hello yet.
    pending: AtomicUsize,
    changes: Mutex<RateLimiter>,
    tx: mpsc::Sender<Remote>,
    redactor: Redactor,
}

/// The connected clients, and the one that holds the controller slot (#274). Every client that passes
/// the uid and token checks stays connected; the slot is taken by the first call that needs it and
/// freed when its holder leaves, so the two change together.
#[derive(Default)]
struct Conns {
    names: Vec<String>,
    controller: Option<String>,
}

/// A line past `LINE_MAX`.
struct TooLong;

/// The next line, without its newline; `None` at the end. A line longer than `LINE_MAX` is never
/// held whole.
async fn read_line(r: &mut BufReader<OwnedReadHalf>) -> Result<Option<String>, Option<TooLong>> {
    let mut buf = Vec::new();
    loop {
        let avail = r.fill_buf().await.map_err(|_| None)?;
        if avail.is_empty() {
            return Ok((!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned()));
        }
        let (take, end) = match avail.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (avail.len(), false),
        };
        buf.extend_from_slice(&avail[..take]);
        r.consume(take + usize::from(end));
        if buf.len() > LINE_MAX {
            return Err(Some(TooLong));
        }
        if end {
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
    }
}

async fn say(w: &mut OwnedWriteHalf, v: &Value) -> io::Result<()> {
    w.write_all(format!("{v}\n").as_bytes()).await
}

/// The strings of a JSON array; anything else in it is skipped.
fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

fn reported(v: &Value) -> busfactory_core::attach::Reported {
    let count = |k: &str| v.get(k).and_then(Value::as_u64);
    busfactory_core::attach::Reported {
        input_tokens: count("input_tokens"),
        output_tokens: count("output_tokens"),
        model: v.get("model").and_then(Value::as_str).map(str::to_owned),
    }
}

/// The keys each op reads besides `op` and `id`; a request that carries another one is refused, so
/// a client that still names a field by an old word gets an error and not another answer.
pub(crate) fn op_keys(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "status" | "next_stop" => &[],
        "transcript" => &["shift", "limit", "since"],
        "send" => &["text"],
        "command" => &["line"],
        "cancel" => &["shift"],
        "permission" => &["prompt", "decision"],
        "attach" => &[
            "claim", "label", "lineage", "pid", "cwd", "requires", "model", "capacity",
        ],
        "resume" => &["client_token"],
        "stop_result" => &[
            "token",
            "status",
            "summary",
            "input_tokens",
            "output_tokens",
            "model",
        ],
        "stop_ack" => &["token", "input_tokens", "output_tokens", "model"],
        "stop_tool_call" => &["token", "name"],
        "attached_route_run" => &["name", "input", "expect"],
        "attached_plan" => &["tool", "target", "input"],
        "attached_journey_status" | "attached_journey_cancel" => &["journey"],
        "attached_journey_resume" => &["journey_id", "reconcile", "expect"],
        "capability" => &["client_token", "capability", "on"],
        "capabilities" => &["client_token", "base", "tools", "depot"],
        "tool" => &[
            "action",
            "pattern",
            "description",
            "drivers",
            "grants",
            "save",
        ],
        "depot_register" => &[
            "ticket",
            "trip",
            "submitter",
            "profile",
            "argv",
            "workspace",
        ],
        "present" => &["claim", "title", "message", "columns", "flow", "rows"],
        _ => return None,
    })
}

/// One request line as an `Ask`, whether it changes the session, and whether it needs the controller
/// slot. Attaching, the capabilities read, resuming and the stop calls never take the slot.
fn ask(v: &Value) -> Result<(Ask, bool, bool), String> {
    let field = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("missing string field {k:?}"))
    };
    let op = field("op")?;
    if let (Some(keys), Some(sent)) = (op_keys(&op), v.as_object()) {
        if let Some(key) = sent
            .keys()
            .find(|k| !["op", "id"].contains(&k.as_str()) && !keys.contains(&k.as_str()))
        {
            return Err(format!("{op}: unknown key {key:?}"));
        }
    }
    Ok(match op.as_str() {
        "status" => (Ask::Status, false, false),
        "transcript" => (
            Ask::Transcript {
                shift: v.get("shift").and_then(Value::as_str).map(str::to_owned),
                limit: v.get("limit").and_then(Value::as_u64).map(|n| n as usize),
                since: v.get("since").and_then(Value::as_i64),
            },
            false,
            true,
        ),
        "send" => (
            Ask::Send {
                text: field("text")?,
            },
            true,
            true,
        ),
        "command" => (
            Ask::Command {
                line: field("line")?,
            },
            true,
            true,
        ),
        "cancel" => (Ask::Cancel { shift: field("shift")? }, true, true),
        "permission" => (
            Ask::Permission {
                id: field("prompt")?,
                decision: field("decision")?,
            },
            true,
            true,
        ),
        "attach" => (
            Ask::Attach {
                claim: v.get("claim").and_then(Value::as_str).map(str::to_owned),
                label: v.get("label").and_then(Value::as_str).map(str::to_owned),
                lineage: strings(v.get("lineage")),
                pid: v.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok()),
                cwd: v.get("cwd").and_then(Value::as_str).map(str::to_owned),
                requires: strings(v.get("requires")),
                model: v.get("model").and_then(Value::as_str).map(str::to_owned),
                capacity: v.get("capacity").and_then(Value::as_u64).and_then(|c| usize::try_from(c).ok()),
            },
            true,
            false,
        ),
        "resume" => (Ask::Resume { token: field("client_token")? }, false, false),
        "next_stop" => (Ask::NextStop, false, false),
        "stop_result" => (
            Ask::StopResult {
                token: field("token")?,
                status: field("status")?,
                summary: field("summary")?,
                usage: reported(v),
            },
            true,
            false,
        ),
        "stop_ack" => (Ask::StopAck { token: field("token")?, usage: reported(v) }, false, false),
        "stop_tool_call" => (
            Ask::StopToolCall {
                token: field("token")?,
                name: field("name")?,
            },
            false,
            false,
        ),
        "attached_route_run" => (
            Ask::AttachedRouteRun {
                name: field("name")?,
                input: v.get("input").and_then(Value::as_str).unwrap_or("").to_owned(),
                expect: v.get("expect").and_then(Value::as_str).map(str::to_owned),
            },
            true,
            false,
        ),
        "attached_plan" => (
            Ask::AttachedPlan {
                tool: field("tool")?,
                target: field("target")?,
                input: v.get("input").and_then(Value::as_str).unwrap_or("").to_owned(),
            },
            false,
            false,
        ),
        "attached_journey_status" => (
            Ask::AttachedJourneyStatus { journey: v.get("journey").and_then(Value::as_str).map(str::to_owned) },
            false,
            false,
        ),
        "attached_journey_cancel" => (Ask::AttachedJourneyCancel { journey: field("journey")? }, true, false),
        "attached_journey_resume" => (
            Ask::AttachedJourneyResume {
                journey_id: field("journey_id")?,
                reconcile: v
                    .get("reconcile")
                    .and_then(Value::as_array)
                    .map_or_else(Vec::new, |a| {
                        a.iter()
                            .filter_map(|r| Some((r.get("stop")?.as_str()?.to_owned(), r.get("applied")?.as_bool()?)))
                            .collect()
                    }),
                expect: v.get("expect").and_then(Value::as_str).map(str::to_owned),
            },
            true,
            false,
        ),
        "capability" => (
            Ask::Capability {
                token: field("client_token")?,
                capability: field("capability")?,
                on: v.get("on").and_then(Value::as_bool).ok_or("missing boolean field \"on\"")?,
            },
            true,
            true,
        ),
        "capabilities" => (
            Ask::Capabilities {
                token: v.get("client_token").and_then(Value::as_str).map(str::to_owned),
                base: strings(v.get("base")),
                tools: strings(v.get("tools")),
                depot: v.get("depot").and_then(Value::as_bool).unwrap_or(false),
            },
            false,
            false,
        ),
        "tool" => {
            let action = field("action")?;
            // Allowing is the keyboard's, so it has no op here.
            if !["add", "list", "remove"].contains(&action.as_str()) {
                return Err("tool: want action add, list or remove".into());
            }
            let change = action != "list";
            (Ask::Tool { request: v.clone() }, change, true)
        }
        "depot_register" => {
            let ticket = field("ticket")?;
            if ticket.is_empty() {
                return Err("depot_register: the ticket id is empty".into());
            }
            let argv = v
                .get("argv")
                .and_then(Value::as_array)
                .filter(|a| a.iter().all(Value::is_string))
                .map(|a| strings(Some(&Value::Array(a.clone()))))
                .ok_or("missing string array field \"argv\"")?;
            (
                Ask::DepotRegister {
                    ticket,
                    trip: field("trip")?,
                    submitter: field("submitter")?,
                    profile: field("profile")?,
                    argv,
                    workspace: field("workspace")?,
                },
                true,
                true,
            )
        }
        "present" => (
            Ask::Present {
                claim: v.get("claim").and_then(Value::as_str).map(str::to_owned),
                title: field("title")?,
                message: v.get("message").and_then(Value::as_str).unwrap_or("").to_owned(),
                columns: strings(v.get("columns")),
                flow: v.get("flow").filter(|f| f.is_object()).cloned(),
                rows: v
                    .get("rows")
                    .and_then(Value::as_array)
                    .map_or_else(Vec::new, |r| r.iter().map(|row| strings(Some(row))).collect()),
            },
            true,
            true,
        ),
        _ => {
            return Err(
                "unknown op: want status, transcript, send, command, cancel, permission, attach, resume, next_stop, stop_result, stop_ack, stop_tool_call, attached_route_run, attached_plan, attached_journey_status, attached_journey_cancel, attached_journey_resume, capability, capabilities, tool, depot_register or present".into(),
            )
        }
    })
}

/// Counts a connection as waiting for its hello until it is dropped.
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn connection(shared: Arc<Shared>, stream: UnixStream) {
    /// How many clients may be connected at once.
    const CONNECTIONS_MAX: usize = 32;
    let waiting = Waiting(&shared.pending);
    // The kernel says who is at the other end; anybody but this user is turned away first.
    let mine = stream.peer_cred().is_ok_and(|c| c.uid() == shared.uid);
    let (r, mut w) = stream.into_split();
    if !mine {
        let _ = say(&mut w, &json!({"ok": false, "error": "refused: the peer is not the user this session runs as"})).await;
        return;
    }
    let mut r = BufReader::new(r);
    let Ok(Ok(Some(hello))) = tokio::time::timeout(HELLO_WITHIN, read_line(&mut r)).await else {
        let _ = say(&mut w, &json!({"ok": false, "error": "refused: no hello"})).await;
        return;
    };
    let hello: Value = serde_json::from_str(&hello).unwrap_or(Value::Null);
    let token = hello.get("token").and_then(Value::as_str).unwrap_or("");
    let good = hello.get("hello").and_then(Value::as_u64) == Some(1)
        && bool::from(token.as_bytes().ct_eq(shared.token.as_bytes()));
    if !good {
        let _ = say(&mut w, &json!({"ok": false, "error": "refused: a hello with this session's token comes first"})).await;
        return;
    }
    let client = client_name(hello.get("client").and_then(Value::as_str).unwrap_or(""));
    let taken = {
        let mut conns = shared.conns.lock().unwrap_or_else(|e| e.into_inner());
        if conns.names.contains(&client) {
            Some(format!(
                "refused: a client named {client} is already connected; start this one under its own name (busfactory mcp --client-name <name>, or BUSFACTORY_CLIENT_NAME), or the user ends the other at the busfactory keyboard with /attach revoke {client}"
            ))
        } else if conns.names.len() >= CONNECTIONS_MAX {
            Some(format!(
                "refused: {CONNECTIONS_MAX} clients are connected, the most this session takes"
            ))
        } else {
            conns.names.push(client.clone());
            None
        }
    };
    if let Some(error) = taken {
        let _ = say(&mut w, &json!({"ok": false, "error": error})).await;
        return;
    }
    drop(waiting);
    let mut kicks = shared.kick.subscribe();
    if shared
        .tx
        .send(Remote::Connected {
            client: client.clone(),
        })
        .await
        .is_ok()
        && say(&mut w, &json!({"ok": true, "session": shared.id}))
            .await
            .is_ok()
    {
        serve_lines(&shared, &client, &mut r, &mut w, &mut kicks).await;
    }
    {
        // The name and, if this client held it, the controller slot go before the session is told.
        let mut conns = shared.conns.lock().unwrap_or_else(|e| e.into_inner());
        conns.names.retain(|n| *n != client);
        if conns.controller.as_deref() == Some(client.as_str()) {
            conns.controller = None;
        }
    }
    let _ = shared.tx.send(Remote::Disconnected { client }).await;
}

/// Ends when the keyboard releases `client`.
async fn released(kicks: &mut tokio::sync::broadcast::Receiver<String>, client: &str) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match kicks.recv().await {
            Ok(name) if name == client => return,
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

/// The lines of a client past its hello, until it goes or breaks the size cap.
async fn serve_lines(
    shared: &Shared,
    client: &str,
    r: &mut BufReader<OwnedReadHalf>,
    w: &mut OwnedWriteHalf,
    kicks: &mut tokio::sync::broadcast::Receiver<String>,
) {
    // The lines a minute are this connection's own. So are the changes that do not take the controller
    // slot (attach, stop results), so a pool of sessions cannot use up the controller's changes; the
    // changes that take the slot share the session's one limit.
    let mut lines = RateLimiter::new(LINES_PER_MINUTE, Instant::now());
    let mut own_changes = RateLimiter::new(CHANGES_PER_MINUTE, Instant::now());
    loop {
        let got = tokio::select! {
            got = tokio::time::timeout(shared.idle, read_line(r)) => got,
            () = released(kicks, client) => {
                let error = "released at the busfactory keyboard (/attach revoke); closing";
                let _ = say(w, &json!({"id": null, "ok": false, "error": error})).await;
                return;
            }
        };
        let line = match got {
            Err(_) => {
                let error = format!(
                    "idle for {} s, so the session is free for the next client; closing",
                    shared.idle.as_secs()
                );
                let _ = say(w, &json!({"id": null, "ok": false, "error": error})).await;
                return;
            }
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None) | Err(None)) => return,
            Ok(Err(Some(TooLong))) => {
                let error = format!("a line is at most {LINE_MAX} bytes; closing");
                let _ = say(w, &json!({"id": null, "ok": false, "error": error})).await;
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        // A read of the capability state is how `busfactory mcp` keeps its cache (on every tool call
        // and on a tick), not the session's work, so it does not use up the lines a minute (#476).
        let parsed = ask(&v);
        let free = matches!(parsed, Ok((Ask::Capabilities { .. }, _, _)));
        let answer = 'answer: {
            if !free {
                if let Err(secs) = lines.take(Instant::now()) {
                    break 'answer Err(format!(
                        "rate limit: at most {LINES_PER_MINUTE} lines a minute, try again in {secs} s"
                    ));
                }
            }
            let (ask, changes, controls) = match parsed {
                Ok(p) => p,
                Err(why) => break 'answer Err(why),
            };
            if controls {
                // The first call that needs the slot takes it; while another client holds it, this
                // one is refused (#274). A refused call uses up none of the session's changes.
                let held = {
                    let mut conns = shared.conns.lock().unwrap_or_else(|e| e.into_inner());
                    match conns.controller.clone() {
                        Some(other) if other != client => Err(other),
                        Some(_) => Ok(false),
                        None => {
                            conns.controller = Some(client.to_owned());
                            Ok(true)
                        }
                    }
                };
                match held {
                    Err(other) => break 'answer Err(format!(
                        "refused: another client ({other}) controls this session, one at a time; the user releases it at the busfactory keyboard with /attach revoke {other}"
                    )),
                    Ok(true) => {
                        let told = Remote::Controls { client: client.to_owned() };
                        if shared.tx.send(told).await.is_err() {
                            return;
                        }
                    }
                    Ok(false) => {}
                }
            }
            let spent = if !changes {
                false
            } else if controls {
                shared
                    .changes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take(Instant::now())
                    .is_err()
            } else {
                own_changes.take(Instant::now()).is_err()
            };
            if spent {
                break 'answer Err(format!(
                    "rate limit: at most {CHANGES_PER_MINUTE} changes to the session a minute"
                ));
            }
            let (reply, answered) = oneshot::channel();
            if shared
                .tx
                .send(Remote::Call {
                    client: client.to_owned(),
                    ask,
                    reply,
                })
                .await
                .is_err()
            {
                return;
            }
            // On a timeout the receiver is dropped here, and the loop drops the call
            // instead of running it late.
            match tokio::time::timeout(ANSWER_WITHIN, answered).await {
                Ok(Ok(answer)) => answer,
                _ => Err(format!(
                    "the session did not answer within {} s (it may be busy, an editor open), so nothing was done",
                    ANSWER_WITHIN.as_secs()
                )),
            }
        };
        let out = match answer {
            Ok(mut result) => {
                shared.redactor.redact_json(&mut result);
                json!({"id": id, "ok": true, "result": result})
            }
            Err(why) => json!({"id": id, "ok": false, "error": shared.redactor.redact(&why)}),
        };
        if say(w, &out).await.is_err() {
            return;
        }
    }
}
