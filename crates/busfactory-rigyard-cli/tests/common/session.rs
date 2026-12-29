use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{json, Value};

use super::{rigyard, Rig};

pub struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    last_id: u64,
    pub saved: BTreeMap<String, Value>,
    pub transcript: Vec<String>,
}

pub fn pick(value: &Value, path: &str) -> Value {
    let mut here = vec![value.clone()];
    for part in path.split('/').filter(|p| !p.is_empty()) {
        here = here
            .into_iter()
            .flat_map(|v| match (part, v) {
                ("*", Value::Array(items)) => items,
                (key, Value::Object(map)) => map.get(key).cloned().into_iter().collect(),
                _ => Vec::new(),
            })
            .collect();
    }
    if path.contains('*') {
        Value::Array(here)
    } else {
        here.into_iter().next().unwrap_or(Value::Null)
    }
}

pub fn subset(expected: &Value, actual: &Value) -> Result<(), String> {
    match (expected, actual) {
        (Value::String(e), _) if e == "$any" => Ok(()),
        (Value::String(e), Value::String(a)) if e.starts_with('~') => {
            if a.contains(&e[1..]) {
                Ok(())
            } else {
                Err(format!("{a:?} does not contain {:?}", &e[1..]))
            }
        }
        (Value::Object(e), Value::Object(a)) => {
            for (key, want) in e {
                let have = a.get(key).ok_or_else(|| format!("missing key {key}"))?;
                subset(want, have).map_err(|m| format!("{key}: {m}"))?;
            }
            Ok(())
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Err(format!("{} items expected, {} found", e.len(), a.len()));
            }
            for (i, (want, have)) in e.iter().zip(a).enumerate() {
                subset(want, have).map_err(|m| format!("[{i}]: {m}"))?;
            }
            Ok(())
        }
        (e, a) if e == a => Ok(()),
        (e, a) => Err(format!("expected {e}, found {a}")),
    }
}

impl Session {
    pub fn start(rig: &Rig, args: &[&str]) -> Session {
        let mut child = rig
            .command(&["mcp"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("rigyard mcp starts");
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Session {
            child,
            stdin,
            lines,
            next_id: 1,
            last_id: 0,
            saved: BTreeMap::new(),
            transcript: Vec::new(),
        }
    }

    pub fn send_raw(&mut self, line: &str) {
        self.transcript.push(format!("-> {line}"));
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn recv(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(90))
            .unwrap_or_else(|e| {
                panic!(
                    "no answer ({e}); transcript:\n{}",
                    self.transcript.join("\n")
                )
            });
        self.transcript.push(format!("<- {line}"));
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not json ({e}): {line}"))
    }

    pub fn no_more_output(&mut self) -> bool {
        self.lines.recv_timeout(Duration::from_millis(300)).is_err()
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.last_id = id;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send_raw(&message.to_string());
        let answer = self.recv();
        assert_eq!(answer["id"], json!(id), "{answer}");
        answer
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    pub fn tool_names(&mut self) -> Vec<String> {
        let answer = self.request("tools/list", json!({}));
        let mut names: Vec<String> = answer["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    fn fill(&self, value: &Value) -> Value {
        match value {
            Value::String(s) if s == "{{last_id}}" => json!(self.last_id),
            Value::String(s) => {
                let mut text = s.clone();
                for (name, saved) in &self.saved {
                    if let Some(plain) = saved.as_str() {
                        text = text.replace(&format!("{{{{{name}}}}}"), plain);
                    }
                }
                Value::String(text)
            }
            Value::Array(items) => Value::Array(items.iter().map(|v| self.fill(v)).collect()),
            Value::Object(map) => {
                Value::Object(map.iter().map(|(k, v)| (k.clone(), self.fill(v))).collect())
            }
            other => other.clone(),
        }
    }

    pub fn close(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

pub fn server_args(path: &str) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let step: Value = serde_json::from_str(line).unwrap();
        if let Some(args) = step.get("server_args") {
            return args
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_owned())
                .collect();
        }
    }
    Vec::new()
}

pub fn replay(rig: &Rig, path: &str) -> Session {
    let args = server_args(path);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut session = Session::start(rig, &refs);
    let text = std::fs::read_to_string(path).unwrap();
    for (n, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let step: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{path}:{}: {e}", n + 1));
        let at = format!("{path}:{}", n + 1);
        if let Some(raw) = step.get("send") {
            let mut message = session.fill(raw);
            message["jsonrpc"] = json!("2.0");
            session.send_raw(&message.to_string());
        } else if let Some(raw) = step.get("send_async") {
            let mut message = session.fill(raw);
            message["jsonrpc"] = json!("2.0");
            message["id"] = json!(session.next_id);
            session.last_id = session.next_id;
            session.next_id += 1;
            session.send_raw(&message.to_string());
        } else if let Some(raw) = step.get("say") {
            let say = session.fill(raw);
            let method = say["method"].as_str().unwrap().to_owned();
            let params = say.get("params").cloned().unwrap_or(json!({}));
            let tries = if step.get("poll").is_some() { 1200 } else { 1 };
            let mut verdict = Err("not tried".to_owned());
            let mut answer = Value::Null;
            for _ in 0..tries {
                answer = session.request(&method, params.clone());
                verdict = match step.get("expect") {
                    Some(expect) => subset(&session.fill(expect), &answer),
                    None => Ok(()),
                };
                if verdict.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(50));
            }
            if let Err(why) = verdict {
                panic!(
                    "{at}: {why}\nlast answer: {answer}\n{}",
                    session.transcript.join("\n")
                );
            }
            if let Some(Value::Object(saves)) = step.get("save") {
                for (name, path) in saves {
                    session
                        .saved
                        .insert(name.clone(), pick(&answer, path.as_str().unwrap()));
                }
            }
        }
    }
    session
}
