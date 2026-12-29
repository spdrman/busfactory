use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::live::{Ask, Asked, LiveCap, SUMMARY_MAX};
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader as AsyncReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::link::peer_uid;
use crate::{check_chain, check_private, private_dir, uid, LINE_MAX};

const HELLO_WITHIN: Duration = Duration::from_secs(5);
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
const GATE_WAIT: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(10 * 60);
const CLIENT_WAIT: Duration = Duration::from_secs(35);
const NOTE_MAX: usize = 200;
const QUESTION_MAX: usize = 4096;
const EXTENSIONS: [&str; 5] = ["sock", "token", "link", "mcp.json", "json"];

fn simple(id: Uuid) -> String {
    id.simple().to_string()
}

fn sibling(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    dir.join(format!("{stem}.{ext}"))
}

fn token_hex() -> String {
    rand::random::<[u8; 32]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn write_new(path: &Path, text: &str) -> io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())
}

fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(stem) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".sock"))
        else {
            continue;
        };
        let dead =
            StdStream::connect(&path).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused);
        if dead {
            for ext in EXTENSIONS {
                let _ = std::fs::remove_file(sibling(dir, stem, ext));
            }
        }
    }
}

fn private_text(path: &Path, owner: u32, what: &str) -> io::Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file()
        || meta.uid() != owner
        || meta.permissions().mode() & 0o077 != 0
        || meta.len() > 64 * 1024
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{what} is not private to this user"),
        ));
    }
    std::fs::read_to_string(path)
}

async fn say(w: &mut OwnedWriteHalf, v: &Value) -> io::Result<()> {
    w.write_all(format!("{v}\n").as_bytes()).await
}

async fn line(r: &mut AsyncReader<OwnedReadHalf>, wait: Duration) -> Option<String> {
    let mut buf = Vec::new();
    let mut limited = (&mut *r).take(LINE_MAX as u64 + 1);
    let n = tokio::time::timeout(wait, limited.read_until(b'\n', &mut buf))
        .await
        .ok()?
        .ok()?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return None;
    }
    buf.pop();
    String::from_utf8(buf).ok()
}

fn refused(why: &str) -> Value {
    json!({"ok": false, "error": format!("refused: {why}")})
}

fn reply(id: &Value, outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => json!({"id": id, "ok": true, "result": result}),
        Err(error) => json!({"id": id, "ok": false, "error": error}),
    }
}

fn same_token(sent: &Value, token: &str) -> bool {
    sent.as_str()
        .is_some_and(|s| bool::from(s.as_bytes().ct_eq(token.as_bytes())))
}

struct Wire {
    cli: Uuid,
    token: String,
    uid: u32,
    bound: AtomicU32,
    answered: AtomicBool,
    gate_wait_ms: AtomicU64,
    idle_ms: AtomicU64,
    asked: mpsc::Sender<Asked>,
}

#[derive(Debug)]
pub struct JourneyLink {
    dir: PathBuf,
    stem: String,
    mcp: PathBuf,
    link: PathBuf,
    wire: Arc<Wire>,
    made: (u64, u64),
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wire")
            .field("cli", &self.cli)
            .finish_non_exhaustive()
    }
}

impl JourneyLink {
    pub fn open(
        dir: &Path,
        cli: Uuid,
        caps: &[LiveCap],
        asked: mpsc::Sender<Asked>,
    ) -> io::Result<Self> {
        private_dir(dir)?;
        sweep(dir);
        let stem = simple(cli);
        let socket = sibling(dir, &stem, "sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let meta = std::fs::symlink_metadata(&socket)?;
        listener.set_nonblocking(true)?;
        let token = token_hex();
        let link = sibling(dir, &stem, "link");
        let mcp = sibling(dir, &stem, "mcp.json");
        write_new(&sibling(dir, &stem, "token"), &token)?;
        write_new(
            &link,
            &json!({
                "cli": cli,
                "socket": socket,
                "token_file": sibling(dir, &stem, "token"),
                "caps": caps,
            })
            .to_string(),
        )?;
        write_new(
            &mcp,
            &json!({
                "mcpServers": {
                    "busfactory": {
                        "command": std::env::current_exe()?,
                        "args": ["mcp", "--journey-link", link],
                    }
                }
            })
            .to_string(),
        )?;
        let wire = Arc::new(Wire {
            cli,
            token,
            uid: uid(),
            bound: AtomicU32::new(0),
            answered: AtomicBool::new(false),
            gate_wait_ms: AtomicU64::new(GATE_WAIT.as_millis() as u64),
            idle_ms: AtomicU64::new(IDLE.as_millis() as u64),
            asked,
        });
        let listener = UnixListener::from_std(listener)?;
        let task = tokio::spawn({
            let wire = wire.clone();
            async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            tokio::spawn(connection(wire.clone(), stream));
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
            }
        });
        Ok(Self {
            dir: dir.to_owned(),
            stem,
            mcp,
            link,
            wire,
            made: (meta.dev(), meta.ino()),
            task,
        })
    }

    pub fn mcp_config(&self) -> &Path {
        &self.mcp
    }

    pub fn link_file(&self) -> &Path {
        &self.link
    }

    pub fn socket(&self) -> PathBuf {
        sibling(&self.dir, &self.stem, "sock")
    }

    pub fn token_file(&self) -> PathBuf {
        sibling(&self.dir, &self.stem, "token")
    }

    pub fn bind(&self, pid: u32) {
        self.wire.bound.store(pid, Ordering::SeqCst);
    }

    pub fn idle(&self, wait: Duration) {
        self.wire
            .idle_ms
            .store(wait.as_millis() as u64, Ordering::SeqCst);
    }

    pub fn gate_wait(&self, wait: Duration) {
        self.wire
            .gate_wait_ms
            .store(wait.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Drop for JourneyLink {
    fn drop(&mut self) {
        self.task.abort();
        let ours =
            std::fs::symlink_metadata(self.socket()).is_ok_and(|m| (m.dev(), m.ino()) == self.made);
        if ours && check_private(&self.dir).is_ok() {
            for ext in EXTENSIONS {
                let _ = std::fs::remove_file(sibling(&self.dir, &self.stem, ext));
            }
        }
    }
}

async fn admit(
    wire: &Wire,
    cred: io::Result<tokio::net::unix::UCred>,
    hello: &str,
) -> Result<(), String> {
    let hello: Value =
        serde_json::from_str(hello).map_err(|_| "the first line is a hello".to_owned())?;
    if hello["hello"] != 1 || !same_token(&hello["token"], &wire.token) {
        return Err("the token is not this CLI's".into());
    }
    let cred = cred.map_err(|e| format!("cannot tell who is asking: {e}"))?;
    if cred.uid() != wire.uid {
        return Err("the peer is not the user this journey runs as".into());
    }
    let bound = wire.bound.load(Ordering::SeqCst);
    if bound == 0 {
        return Err("this CLI has not started yet".into());
    }
    let pid = cred
        .pid()
        .and_then(|p| u32::try_from(p).ok())
        .ok_or("cannot tell which process is asking")?;
    let below = tokio::task::spawn_blocking(move || busfactory_supervisor::descends(pid, bound))
        .await
        .unwrap_or(false);
    if !below {
        return Err("the peer is not a process of this CLI".into());
    }
    Ok(())
}

async fn connection(wire: Arc<Wire>, stream: UnixStream) {
    let cred = stream.peer_cred();
    let (read, mut write) = stream.into_split();
    let mut read = AsyncReader::new(read);
    let Some(first) = line(&mut read, HELLO_WITHIN).await else {
        return;
    };
    if let Err(why) = admit(&wire, cred, &first).await {
        let _ = say(&mut write, &refused(&why)).await;
        return;
    }
    if say(&mut write, &json!({"ok": true})).await.is_err() {
        return;
    }
    let idle = || Duration::from_millis(wire.idle_ms.load(Ordering::SeqCst));
    while let Some(text) = line(&mut read, idle()).await {
        let answer = answer(&wire, &text).await;
        if say(&mut write, &answer).await.is_err() {
            return;
        }
    }
}

fn too_big(ask: &Ask) -> Option<String> {
    match ask {
        Ask::Note { text }
            if text.trim().is_empty()
                || text.chars().count() > NOTE_MAX
                || text.chars().any(char::is_control) =>
        {
            Some(format!(
                "a note is one line of at most {NOTE_MAX} characters"
            ))
        }
        Ask::Gate { question } if question.trim().is_empty() || question.len() > QUESTION_MAX => {
            Some(format!("a question is 1 to {QUESTION_MAX} bytes"))
        }
        Ask::Result { summary, .. } if summary.len() > SUMMARY_MAX => Some(format!(
            "a result summary is at most {SUMMARY_MAX} bytes: put the rest in a file and name it"
        )),
        _ => None,
    }
}

async fn answer(wire: &Wire, text: &str) -> Value {
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(text) else {
        return refused("a request is a JSON object");
    };
    let id = fields.remove("id").unwrap_or(Value::Null);
    let ask: Ask = match serde_json::from_value(Value::Object(fields)) {
        Ok(ask) => ask,
        Err(e) => return reply(&id, Err(format!("not an ask this journey takes: {e}"))),
    };
    if let Some(why) = too_big(&ask) {
        return reply(&id, Err(why));
    }
    let gate = matches!(ask, Ask::Gate { .. });
    let result = matches!(ask, Ask::Result { .. });
    if matches!(ask, Ask::NextStop {}) && wire.answered.load(Ordering::SeqCst) {
        return reply(
            &id,
            Ok(
                json!({"stop": null, "message": "there is nothing more: the result of this stop is recorded"}),
            ),
        );
    }
    if result && wire.answered.swap(true, Ordering::SeqCst) {
        return reply(
            &id,
            Ok(json!({"message": "already recorded: the first stop_result counts"})),
        );
    }
    let (reply_to, back) = oneshot::channel();
    let sent = wire
        .asked
        .send(Asked {
            cli: wire.cli,
            ask,
            reply: reply_to,
        })
        .await;
    let release = || {
        if result {
            wire.answered.store(false, Ordering::SeqCst);
        }
    };
    if sent.is_err() {
        release();
        return reply(&id, Err("the journey is gone".into()));
    }
    let wait = if gate {
        Duration::from_millis(wire.gate_wait_ms.load(Ordering::SeqCst))
    } else {
        ANSWER_WITHIN
    };
    match tokio::time::timeout(wait, back).await {
        Ok(Ok(Ok(value))) => reply(&id, Ok(value)),
        Ok(Ok(Err(why))) => {
            release();
            reply(&id, Err(why))
        }
        Ok(Err(_)) => {
            release();
            reply(
                &id,
                Err("the journey dropped the ask without an answer".into()),
            )
        }
        Err(_) if gate => reply(
            &id,
            Ok(
                json!({"pending": true, "message": "the person has not answered yet: the answer comes as your next prompt"}),
            ),
        ),
        Err(_) => {
            release();
            reply(&id, Err("the journey did not answer in time".into()))
        }
    }
}

struct Open {
    reader: BufReader<StdStream>,
    writer: StdStream,
    next: u64,
}

enum Fail {
    Lost(String),
    Late(String),
    Said(String),
}

impl Fail {
    fn wire(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                Self::Late("the journey did not answer in time: call again".into())
            }
            _ => Self::Lost(e.to_string()),
        }
    }

    fn text(self) -> String {
        let (Self::Lost(why) | Self::Late(why) | Self::Said(why)) = self;
        why
    }
}

fn dial(socket: &Path, token_file: &Path, owner: u32) -> Result<Open, String> {
    let parent = socket.parent().ok_or("the socket has no directory")?;
    check_chain(parent).map_err(|e| e.to_string())?;
    let meta = std::fs::symlink_metadata(socket)
        .map_err(|e| format!("cannot reach {}: {e}", socket.display()))?;
    if !meta.file_type().is_socket() || meta.uid() != owner {
        return Err("the socket is not one owned by this user".into());
    }
    let writer = StdStream::connect(socket)
        .map_err(|e| format!("cannot reach {}: {e}", socket.display()))?;
    match peer_uid(&writer) {
        Ok(peer) if peer == owner => {}
        Ok(_) => return Err("the process behind the socket is not this user".into()),
        Err(e) => return Err(format!("cannot tell who is behind the socket: {e}")),
    }
    let token = private_text(token_file, owner, "the token file").map_err(|e| e.to_string())?;
    writer
        .set_read_timeout(Some(CLIENT_WAIT))
        .map_err(|e| e.to_string())?;
    writer
        .set_write_timeout(Some(CLIENT_WAIT))
        .map_err(|e| e.to_string())?;
    let reader = BufReader::new(writer.try_clone().map_err(|e| e.to_string())?);
    let mut open = Open {
        reader,
        writer,
        next: 0,
    };
    let hello = json!({"hello": 1, "token": token.trim()});
    writeln!(open.writer, "{hello}").map_err(|e| e.to_string())?;
    let answer = read_reply(&mut open.reader).map_err(Fail::text)?;
    match answer["ok"] {
        Value::Bool(true) => Ok(open),
        _ => Err(answer["error"].as_str().unwrap_or("refused").to_owned()),
    }
}

fn read_reply(reader: &mut BufReader<StdStream>) -> Result<Value, Fail> {
    let mut text = String::new();
    let n = reader
        .by_ref()
        .take(LINE_MAX as u64 + 1)
        .read_line(&mut text)
        .map_err(Fail::wire)?;
    if n == 0 {
        return Err(Fail::Lost("the journey closed the connection".into()));
    }
    serde_json::from_str(&text)
        .map_err(|_| Fail::Lost("the journey sent something that is not JSON".to_owned()))
}

fn exchange(open: &mut Open, mut request: Value, wait: Duration) -> Result<Value, Fail> {
    let _ = open.writer.set_read_timeout(Some(wait));
    open.next += 1;
    let id = open.next;
    request["id"] = json!(id);
    writeln!(open.writer, "{request}").map_err(Fail::wire)?;
    let answer = read_reply(&mut open.reader)?;
    if answer["id"] != json!(id) && answer["ok"] == true {
        return Err(Fail::Lost("the journey answered out of turn".into()));
    }
    match answer["ok"] {
        Value::Bool(true) => Ok(answer["result"].clone()),
        _ => Err(Fail::Said(
            answer["error"]
                .as_str()
                .unwrap_or("the journey refused")
                .to_owned(),
        )),
    }
}

pub struct JourneyClient {
    link: PathBuf,
    open: Mutex<Option<Open>>,
}

impl JourneyClient {
    pub fn new(link: PathBuf) -> Self {
        Self {
            link,
            open: Mutex::new(None),
        }
    }

    fn connect(&self) -> Result<Open, String> {
        let text = private_text(&self.link, uid(), "the link file").map_err(|e| e.to_string())?;
        let linked: Value =
            serde_json::from_str(&text).map_err(|e| format!("the link file: {e}"))?;
        let path = |key: &str| {
            linked[key]
                .as_str()
                .map(PathBuf::from)
                .ok_or_else(|| format!("the link file has no {key}"))
        };
        dial(&path("socket")?, &path("token_file")?, uid())
    }

    pub fn caps(&self) -> Result<Vec<LiveCap>, String> {
        let text = private_text(&self.link, uid(), "the link file").map_err(|e| e.to_string())?;
        let linked: Value =
            serde_json::from_str(&text).map_err(|e| format!("the link file: {e}"))?;
        serde_json::from_value(linked["caps"].clone())
            .map_err(|e| format!("the link file: caps: {e}"))
    }
}

impl busfactory_mcp::JourneyAsk for JourneyClient {
    fn ask(&self, ask: Value) -> Result<Value, String> {
        let wait = if ask["ask"] == "gate" {
            GATE_WAIT + Duration::from_secs(5)
        } else {
            CLIENT_WAIT
        };
        let mut guard = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let mut again = guard.is_some();
        loop {
            let mut open = match guard.take() {
                Some(open) => open,
                None => self.connect()?,
            };
            match exchange(&mut open, ask.clone(), wait) {
                Err(Fail::Lost(_)) if again => again = false,
                Err(why @ (Fail::Lost(_) | Fail::Late(_))) => return Err(why.text()),
                said => {
                    *guard = Some(open);
                    return said.map_err(Fail::text);
                }
            }
        }
    }
}

struct Stopper {
    journey: Uuid,
    token: String,
    uid: u32,
    stop: mpsc::Sender<Uuid>,
}

pub struct Operator {
    dir: PathBuf,
    stem: String,
    made: (u64, u64),
    task: tokio::task::JoinHandle<()>,
}

fn operator_stem(journey: Uuid) -> String {
    format!("op{}", simple(journey))
}

impl Operator {
    pub fn open(
        dir: &Path,
        journey: Uuid,
        route: &str,
        stop: mpsc::Sender<Uuid>,
    ) -> io::Result<Self> {
        private_dir(dir)?;
        sweep(dir);
        let stem = operator_stem(journey);
        let socket = sibling(dir, &stem, "sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let meta = std::fs::symlink_metadata(&socket)?;
        listener.set_nonblocking(true)?;
        let token = token_hex();
        write_new(&sibling(dir, &stem, "token"), &token)?;
        write_new(
            &sibling(dir, &stem, "json"),
            &json!({"journey": journey, "route": route, "pid": std::process::id()}).to_string(),
        )?;
        let stopper = Arc::new(Stopper {
            journey,
            token,
            uid: uid(),
            stop,
        });
        let listener = UnixListener::from_std(listener)?;
        let task = tokio::spawn({
            let stopper = stopper.clone();
            async move {
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            tokio::spawn(operator_connection(stopper.clone(), stream));
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
            }
        });
        Ok(Self {
            dir: dir.to_owned(),
            stem,
            made: (meta.dev(), meta.ino()),
            task,
        })
    }

    pub fn socket(&self) -> PathBuf {
        sibling(&self.dir, &self.stem, "sock")
    }

    pub fn token_file(&self) -> PathBuf {
        sibling(&self.dir, &self.stem, "token")
    }

    pub fn going(dir: &Path) -> Vec<(Uuid, String)> {
        if check_private(dir).is_err() {
            return Vec::new();
        }
        let mut found: Vec<(Uuid, String)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let stem = path
                    .file_name()?
                    .to_str()?
                    .strip_suffix(".json")?
                    .to_owned();
                stem.strip_prefix("op")?;
                StdStream::connect(sibling(dir, &stem, "sock")).ok()?;
                let text = private_text(&path, uid(), "the journey's info file").ok()?;
                let info: Value = serde_json::from_str(&text).ok()?;
                Some((
                    info["journey"]
                        .as_str()
                        .and_then(|j| Uuid::parse_str(j).ok())?,
                    info["route"].as_str()?.to_owned(),
                ))
            })
            .collect();
        found.sort();
        found
    }

    pub fn stop(dir: &Path, journey: Uuid) -> io::Result<()> {
        let stem = operator_stem(journey);
        let gone = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("journey {journey} is not going here"),
            )
        };
        if !sibling(dir, &stem, "sock").exists() {
            return Err(gone());
        }
        let mut open = dial(
            &sibling(dir, &stem, "sock"),
            &sibling(dir, &stem, "token"),
            uid(),
        )
        .map_err(|e| {
            if e.contains("cannot reach") {
                gone()
            } else {
                io::Error::other(e)
            }
        })?;
        exchange(&mut open, json!({"op": "stop"}), CLIENT_WAIT)
            .map(|_| ())
            .map_err(|e| io::Error::other(e.text()))
    }
}

impl Drop for Operator {
    fn drop(&mut self) {
        self.task.abort();
        let ours =
            std::fs::symlink_metadata(self.socket()).is_ok_and(|m| (m.dev(), m.ino()) == self.made);
        if ours && check_private(&self.dir).is_ok() {
            for ext in EXTENSIONS {
                let _ = std::fs::remove_file(sibling(&self.dir, &self.stem, ext));
            }
        }
    }
}

async fn operator_connection(stopper: Arc<Stopper>, stream: UnixStream) {
    let cred = stream.peer_cred();
    let (read, mut write) = stream.into_split();
    let mut read = AsyncReader::new(read);
    let Some(first) = line(&mut read, HELLO_WITHIN).await else {
        return;
    };
    let hello: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    let me = cred.is_ok_and(|c| c.uid() == stopper.uid);
    if hello["hello"] != 1 || !same_token(&hello["token"], &stopper.token) || !me {
        let _ = say(
            &mut write,
            &refused("the token or the user is not this journey's"),
        )
        .await;
        return;
    }
    if say(&mut write, &json!({"ok": true})).await.is_err() {
        return;
    }
    while let Some(text) = line(&mut read, IDLE).await {
        let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let id = request["id"].clone();
        let only_stop = request["op"] == "stop"
            && request
                .as_object()
                .is_some_and(|m| m.keys().all(|k| k == "id" || k == "op"));
        let answer = if only_stop {
            match stopper.stop.send(stopper.journey).await {
                Ok(()) => reply(&id, Ok(json!({"stopping": true}))),
                Err(_) => reply(&id, Err("the journey is gone".into())),
            }
        } else {
            reply(
                &id,
                Err("the operator socket takes stop and nothing else".into()),
            )
        };
        if say(&mut write, &answer).await.is_err() {
            return;
        }
    }
}
