use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use busfactory_core::live::transcript;
use serde_json::{json, Value};
use uuid::Uuid;

const FLAGS: &str = "--session-id --resume --permission-mode --settings --mcp-config --strict-mcp-config --allowedTools --model --tools --disallowedTools --append-system-prompt";

pub fn install(home: &Path) {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let test = std::env::current_exe().unwrap();
    let script = format!(
        r##"#!/bin/sh
case "$1" in
  --version) echo "2.1.311 (Claude Code)"; exit 0;;
  --help) for f in {FLAGS}; do printf '  %s <value>  text\n' "$f"; done; exit 0;;
esac
STAND_IN_ARGS=$(printf '%s\037' "$@")
export STAND_IN_ARGS
stty raw -echo
exec '{}' --exact stand_in --ignored --nocapture
"##,
        test.display()
    );
    let tools = [
        "sh", "stty", "cat", "git", "ps", "kill", "sleep", "printf", "env", "uname", "head", "tr",
        "sed", "grep", "ls", "rm", "mkdir", "date", "id", "dirname", "basename", "setsid",
    ];
    for tool in tools {
        let real = ["/usr/bin", "/bin"].map(|dir| Path::new(dir).join(tool));
        if let Some(real) = real.into_iter().find(|p| p.exists()) {
            std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
        }
    }
    let exe = bin.join("claude");
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

pub fn only_path(home: &Path) -> PathBuf {
    let bin = home.join("bin");
    let claude = bin.join("claude");
    if let Ok(found) = std::fs::symlink_metadata(&claude) {
        assert!(found.is_file(), "a link could lead to a real claude");
        let script = std::fs::read_to_string(&claude).expect("a stand-in is a script");
        assert!(
            script.starts_with("#!/bin/sh") && script.contains("2.1.311 (Claude Code)"),
            "only a stand-in may be started: {script}"
        );
    }
    for tool in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
        let leads_to = tool.path().canonicalize().unwrap();
        assert!(
            tool.file_name() == "claude" || !leads_to.to_string_lossy().contains("claude"),
            "{}",
            leads_to.display()
        );
    }
    bin
}

pub fn log(home: &Path) -> Vec<Value> {
    std::fs::read_to_string(home.join("stand-in.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

struct Mcp {
    child: Child,
    to: ChildStdin,
    from: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Mcp {
    fn start(config: &str) -> Self {
        let config: Value =
            serde_json::from_str(&std::fs::read_to_string(config).unwrap()).unwrap();
        let server = &config["mcpServers"]["busfactory"];
        let args: Vec<&str> = server["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let mut child = Command::new(server["command"].as_str().unwrap())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (to, from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut mcp = Self {
            child,
            to,
            from: BufReader::new(from),
            next: 0,
        };
        mcp.ask(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "stand-in", "version": "1" },
            }),
        );
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        writeln!(mcp.to, "{ready}").unwrap();
        mcp
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let ask = json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params });
        writeln!(self.to, "{ask}").unwrap();
        loop {
            let mut line = String::new();
            if self.from.read_line(&mut line).unwrap_or(0) == 0 {
                return json!({ "error": "the server is gone" });
            }
            let answer: Value = serde_json::from_str(&line).unwrap_or_default();
            if answer["id"] == self.next {
                return answer;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> String {
        let answer = self.ask(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        answer["result"]["content"][0]["text"]
            .as_str()
            .map_or_else(|| answer.to_string(), str::to_owned)
    }

    fn tools(&mut self) -> Vec<String> {
        let listed = self.ask("tools/list", json!({}));
        listed["result"]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| format!("mcp__busfactory__{}", t["name"].as_str().unwrap()))
            .collect()
    }
}

struct StandIn {
    home: PathBuf,
    cwd: PathBuf,
    command: String,
    session: Uuid,
    keys: Receiver<u8>,
    mcp: Mcp,
    messages: u64,
    tools: u64,
}

impl StandIn {
    fn note(&self, what: Value) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("stand-in.jsonl"))
            .unwrap();
        let mut line = json!({ "session": self.session, "pid": std::process::id() });
        for (k, v) in what.as_object().unwrap() {
            line[k] = v.clone();
        }
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn say(&self, text: &str) {
        let mut out = std::io::stdout().lock();
        out.write_all(format!("{text}\r\n").as_bytes()).unwrap();
        out.flush().unwrap();
    }

    fn post(&self, line: Value) {
        let mut hook = Command::new("sh")
            .args(["-c", &self.command])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let _ = hook
            .stdin
            .take()
            .unwrap()
            .write_all(line.to_string().as_bytes());
        hook.wait().unwrap();
    }

    fn hook(&self, name: &str, more: Value) {
        let mut line = json!({
            "session_id": self.session,
            "hook_event_name": name,
            "transcript_path": self.transcript(),
            "cwd": self.cwd,
        });
        for (k, v) in more.as_object().unwrap() {
            line[k] = v.clone();
        }
        self.post(line);
    }

    fn transcript(&self) -> PathBuf {
        transcript(&self.home.join(".claude"), &self.cwd, self.session)
    }

    fn write_down(&self, entry: Value) {
        let path = self.transcript();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(format!("{entry}\n").as_bytes()).unwrap();
    }

    fn line(&self) -> Option<String> {
        let mut typed = Vec::new();
        loop {
            let byte = self.keys.recv().ok()?;
            let pasting = {
                let text = String::from_utf8_lossy(&typed);
                text.rfind("\u{1b}[200~") > text.rfind("\u{1b}[201~")
            };
            if byte == b'\r' && !pasting {
                let text = String::from_utf8_lossy(&typed).into_owned();
                return Some(text.replace("\u{1b}[200~", "").replace("\u{1b}[201~", ""));
            }
            typed.push(byte);
        }
    }

    fn permission(&mut self, tool: &str) {
        self.tools += 1;
        let id = format!("toolu_{}_{}", self.session.simple(), self.tools);
        let about = json!({ "tool_name": tool, "tool_use_id": id, "tool_input": {} });
        self.hook("PreToolUse", about.clone());
        self.hook(
            "PermissionRequest",
            json!({ "tool_name": tool, "tool_input": {} }),
        );
        self.say(&format!("  {tool} wants to run. Do you want to proceed?"));
        self.say("  > 1. Yes");
        self.say("    2. No");
        let key = self.keys.recv().unwrap_or(b'2');
        self.note(json!({ "did": "permission", "key": char::from(key).to_string() }));
        if key == b'1' {
            self.say(&format!("  {tool} ran"));
            self.hook("PostToolUse", about);
        } else {
            self.say(&format!("  {tool} was denied"));
            self.hook("PermissionDenied", about);
        }
    }

    fn pay(&mut self) {
        self.messages += 1;
        self.note(json!({ "did": "paid" }));
        self.write_down(json!({
            "type": "assistant",
            "message": {
                "id": format!("msg_{}_{}", self.session.simple(), self.messages),
                "usage": {
                    "input_tokens": 1200,
                    "output_tokens": 340,
                    "cache_read_input_tokens": 5000,
                    "cache_creation_input_tokens": 60,
                },
            },
        }));
        self.post(json!({
            "session_id": self.session,
            "model": { "id": "stand-in" },
            "cost": { "total_cost_usd": 0.42 * self.messages as f64 },
        }));
    }

    fn turn(&mut self, prompt: &str) {
        self.note(json!({ "did": "prompt", "prompt": prompt }));
        self.write_down(
            json!({ "type": "user", "message": { "role": "user", "content": prompt } }),
        );
        self.hook("UserPromptSubmit", json!({ "prompt": prompt }));
        let task = prompt.split("paste here: ").nth(1).unwrap_or(prompt);
        let task = task.split(" end of busfactory delivery ").next().unwrap();
        self.say(&format!("> {}", task.lines().next().unwrap_or_default()));
        let mut summary = format!("did: {}", task.lines().next().unwrap_or_default());
        let (mut result, mut stop) = (true, true);
        for line in task.lines() {
            let (word, rest) = line.split_once(": ").unwrap_or((line, ""));
            match word {
                "permit" => self.permission(rest),
                "ask" => {
                    self.say(&format!("  asking: {rest}"));
                    let answer = self.mcp.call("gate_request", json!({ "question": rest }));
                    self.note(json!({ "did": "asked", "answer": answer }));
                    summary = format!("{summary}, heard {answer}");
                }
                "note" => {
                    self.mcp.call("stop_note", json!({ "text": rest }));
                }
                "wait" => {
                    self.say("  working on it...");
                    self.note(json!({ "did": "waiting", "for": rest }));
                    while !self.home.join(rest).exists() {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                "pay" => self.pay(),
                "crash" => std::process::exit(7),
                "nothing" => result = false,
                "linger" => stop = false,
                _ => {}
            }
        }
        self.pay();
        if result {
            for _ in 0..2 {
                let said = self.mcp.call(
                    "stop_result",
                    json!({ "completed": true, "summary": summary }),
                );
                self.note(json!({ "did": "result", "said": said }));
            }
        }
        self.say(&format!("  {summary}"));
        if stop {
            self.hook("Stop", json!({ "stop_hook_active": false }));
        } else {
            self.note(json!({ "did": "lingering" }));
        }
    }
}

pub fn run() {
    let args = std::env::var("STAND_IN_ARGS").unwrap();
    let args: Vec<&str> = args.trim_end_matches('\u{1f}').split('\u{1f}').collect();
    let after = |flag: &str| {
        let at = args.iter().position(|a| *a == flag)?;
        args.get(at + 1).copied()
    };
    let resumed = after("--resume");
    let session = resumed.or(after("--session-id")).unwrap();
    let settings = std::fs::read_to_string(after("--settings").unwrap()).unwrap();
    let settings: Value = serde_json::from_str(&settings).unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let (to, keys) = channel();
    std::thread::spawn(move || {
        for byte in std::io::stdin().lock().bytes() {
            if byte.is_err() || to.send(byte.unwrap()).is_err() {
                return;
            }
        }
    });
    let mut me = StandIn {
        home,
        cwd: std::env::current_dir().unwrap(),
        command: settings["statusLine"]["command"]
            .as_str()
            .unwrap()
            .to_owned(),
        session: Uuid::parse_str(session).unwrap(),
        keys,
        mcp: Mcp::start(after("--mcp-config").unwrap()),
        messages: 0,
        tools: 0,
    };
    print!("\u{1b}[2J\u{1b}[H");
    me.say("Claude Code (stand-in for the tests)");
    let tools = me.mcp.tools();
    let env: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
    me.note(json!({ "did": "start", "args": args, "tools": tools, "env": env }));
    if resumed.is_some() && !me.transcript().exists() {
        me.say("No conversation found");
        std::process::exit(1);
    }
    let source = if resumed.is_some() {
        "resume"
    } else {
        "startup"
    };
    me.hook("SessionStart", json!({ "source": source }));
    let size = rustix::termios::tcgetwinsize(std::io::stdin()).unwrap();
    let mut size = (size.ws_col, size.ws_row);
    me.note(json!({ "did": "size", "cols": size.0, "rows": size.1 }));
    let watcher = (me.home.clone(), me.session);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        let Ok(now) = rustix::termios::tcgetwinsize(std::io::stdin()) else {
            return;
        };
        if size != (now.ws_col, now.ws_row) {
            size = (now.ws_col, now.ws_row);
            let line =
                json!({ "session": watcher.1, "did": "size", "cols": size.0, "rows": size.1 });
            let file = std::fs::OpenOptions::new()
                .append(true)
                .open(watcher.0.join("stand-in.jsonl"));
            let _ = file.unwrap().write_all(format!("{line}\n").as_bytes());
        }
    });
    while let Some(prompt) = me.line() {
        me.turn(&prompt);
    }
    let _ = me.mcp.child.kill();
}
