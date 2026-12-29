use std::collections::{BTreeSet, VecDeque};
use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

use busfactory_rigyard_launch::spec::Level;
use serde_json::{json, Map, Value};

use crate::doctor;
use crate::exit::{Fail, Res, USAGE};
use crate::jobs::{self, SubmitSpec};
use crate::state::State;
use crate::view::{job_view, overview};

struct Tool {
    name: &'static str,
    gate: &'static str,
    about: &'static str,
    fields: &'static [(&'static str, &'static str, bool)],
}

const TOOLS: [Tool; 13] = [
    Tool {
        name: "rigyard_audit",
        gate: "",
        about: "The admission ledger events in order.",
        fields: &[],
    },
    Tool {
        name: "rigyard_doctor",
        gate: "",
        about: "Checks of the state, the launcher, the command word on PATH, competing wrappers and the routing.",
        fields: &[],
    },
    Tool {
        name: "rigyard_hosts",
        gate: "",
        about: "Hosts with their slots, free capacity and reservations.",
        fields: &[],
    },
    Tool {
        name: "rigyard_list",
        gate: "",
        about: "Jobs, newest first, optionally only those in one state.",
        fields: &[("state", "string", false), ("limit", "integer", false)],
    },
    Tool {
        name: "rigyard_logs",
        gate: "",
        about: "A bounded page of the combined output of the latest attempt, by byte offset.",
        fields: &[
            ("job_id", "string", true),
            ("offset", "integer", false),
            ("limit", "integer", false),
        ],
    },
    Tool {
        name: "rigyard_queue",
        gate: "",
        about: "Counts, every job with the reason it waits, and the hosts with their reservations.",
        fields: &[],
    },
    Tool {
        name: "rigyard_report",
        gate: "",
        about: "Counts of jobs, attempts, receipts, held attempts and outcomes.",
        fields: &[],
    },
    Tool {
        name: "rigyard_status",
        gate: "",
        about: "One job: state, the reason it waits, protection level and outcome.",
        fields: &[("job_id", "string", true)],
    },
    Tool {
        name: "rigyard_wait",
        gate: "",
        about: "Waits for a job to end or for timeout_ms to pass. terminal says which.",
        fields: &[("job_id", "string", true), ("timeout_ms", "integer", false)],
    },
    Tool {
        name: "rigyard_submit",
        gate: "submit",
        about: "Queues a command and starts a driver for it. The job id comes back at once.",
        fields: &[
            ("argv", "array", true),
            ("project", "string", false),
            ("cwd", "string", false),
            ("cpus", "string", false),
            ("memory", "string", false),
            ("priority", "string", false),
            ("host", "string", false),
            ("queue_timeout", "integer", false),
            ("timeout", "integer", false),
            ("idempotency_key", "string", false),
        ],
    },
    Tool {
        name: "rigyard_retry",
        gate: "submit",
        about: "Queues the same command again as a new job. An earlier attempt of unknown outcome needs acknowledge_unknown.",
        fields: &[
            ("job_id", "string", true),
            ("acknowledge_unknown", "boolean", false),
        ],
    },
    Tool {
        name: "rigyard_cancel",
        gate: "control",
        about: "Takes a queued job out of the queue or asks a running one to stop.",
        fields: &[("job_id", "string", true)],
    },
    Tool {
        name: "rigyard_tune",
        gate: "admin",
        about: "Changes the slots and headroom of a host through the ledger.",
        fields: &[
            ("alias", "string", true),
            ("slots", "integer", false),
            ("headroom_cpus", "string", false),
            ("headroom_memory", "string", false),
            ("max_probe_age", "integer", false),
        ],
    },
];

enum ToolError {
    BadArgs(String),
    Failed(Fail),
}

impl From<Fail> for ToolError {
    fn from(fail: Fail) -> Self {
        Self::Failed(fail)
    }
}

type ToolRes = Result<Value, ToolError>;

pub fn parse_allow(words: &[String]) -> Res<BTreeSet<String>> {
    const GATES: [&str; 3] = ["submit", "control", "admin"];
    for word in words {
        if !GATES.contains(&word.as_str()) {
            return Err(Fail::new(
                USAGE,
                format!("--allow takes {}, not {word:?}", GATES.join(", ")),
            ));
        }
    }
    Ok(words.iter().cloned().collect())
}

fn text_arg<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ToolError::BadArgs(format!("{name} must be a string"))),
    }
}

fn need<'a>(args: &'a Value, name: &str) -> Result<&'a str, ToolError> {
    text_arg(args, name)?.ok_or_else(|| ToolError::BadArgs(format!("{name} is required")))
}

fn number_arg(args: &Value, name: &str) -> Result<Option<u64>, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| ToolError::BadArgs(format!("{name} must be a whole number"))),
    }
}

fn answer(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_result(value: Value, is_error: bool, text: Option<String>) -> Value {
    let text = text.unwrap_or_else(|| value.to_string());
    let mut result = json!({"content": [{"type": "text", "text": text}], "isError": is_error});
    if !is_error {
        result["structuredContent"] = value;
    }
    result
}

struct Server {
    allow: BTreeSet<String>,
    client: String,
    lines: Receiver<String>,
    backlog: VecDeque<String>,
}

impl Server {
    fn enabled(&self, tool: &Tool) -> bool {
        tool.gate.is_empty() || self.allow.contains(tool.gate)
    }

    fn handle(&mut self, line: &str, out: &mut impl Write) -> std::io::Result<()> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return writeln!(out, "{}", failure(&Value::Null, -32700, "parse error"));
        };
        let Some(method) = message["method"].as_str() else {
            return Ok(());
        };
        let Some(id) = message.get("id").cloned() else {
            return Ok(());
        };
        let params = &message["params"];
        let reply = match method {
            "initialize" => {
                const VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                if let Some(name) = params["clientInfo"]["name"].as_str() {
                    self.client = name.to_owned();
                }
                answer(
                    &id,
                    json!({
                        "protocolVersion": if VERSIONS.contains(&asked) { asked } else { "2025-06-18" },
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "rigyard", "version": env!("CARGO_PKG_VERSION")},
                    }),
                )
            }
            "ping" => answer(&id, json!({})),
            "tools/list" => {
                let tools: Vec<Value> = TOOLS
                    .iter()
                    .filter(|t| self.enabled(t))
                    .map(|t| {
                        let properties: Map<String, Value> = t
                            .fields
                            .iter()
                            .map(|(name, kind, _)| {
                                let mut field = json!({"type": kind});
                                if *kind == "array" {
                                    field["items"] = json!({"type": "string"});
                                }
                                ((*name).to_owned(), field)
                            })
                            .collect();
                        let required: Vec<&str> =
                            t.fields.iter().filter(|f| f.2).map(|f| f.0).collect();
                        json!({
                            "name": t.name,
                            "description": t.about,
                            "inputSchema": {"type": "object", "properties": properties, "required": required},
                            "annotations": {"readOnlyHint": t.gate.is_empty()},
                        })
                    })
                    .collect();
                answer(&id, json!({"tools": tools}))
            }
            "tools/call" => {
                let asked = params["name"].as_str().unwrap_or_default();
                let name = match asked {
                    "rigyard_passengers" => "rigyard_list",
                    "rigyard_buses" => "rigyard_hosts",
                    other => other,
                };
                let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
                    return writeln!(out, "{}", failure(&id, -32602, &format!("no tool {asked}")));
                };
                if !self.enabled(tool) {
                    let text = format!(
                        "{name} is switched off. Start the server with --allow {} to use it",
                        tool.gate
                    );
                    return writeln!(
                        out,
                        "{}",
                        answer(&id, tool_result(Value::Null, true, Some(text)))
                    );
                }
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                for (field, _, required) in tool.fields {
                    if *required && args.get(*field).is_none_or(Value::is_null) {
                        return writeln!(
                            out,
                            "{}",
                            failure(&id, -32602, &format!("{field} is required"))
                        );
                    }
                }
                let mut gave_up = false;
                let mut backlog = std::mem::take(&mut self.backlog);
                let result = {
                    let lines = &self.lines;
                    let mut probe = || {
                        loop {
                            match lines.try_recv() {
                                Ok(line) => {
                                    let cancelled =
                                        serde_json::from_str::<Value>(&line).is_ok_and(|m| {
                                            m["method"] == "notifications/cancelled"
                                                && m["params"]["requestId"] == id
                                        });
                                    if cancelled {
                                        gave_up = true;
                                    } else {
                                        backlog.push_back(line);
                                    }
                                }
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    gave_up = true;
                                    break;
                                }
                            }
                        }
                        gave_up
                    };
                    (|| -> ToolRes {
                        let client = self.client.as_str();
                        let abandoned: &mut dyn FnMut() -> bool = &mut probe;
                        let args = &args;
                        let mut state = State::open()?;
                        match name {
                            "rigyard_audit" => {
                                let events = state.ledger.events().map_err(Fail::from)?;
                                Ok(json!({"events": events}))
                            }
                            "rigyard_doctor" => Ok(json!({"checks": doctor::run()})),
                            "rigyard_hosts" => Ok(json!({"hosts": overview(&state, 200)?.hosts})),
                            "rigyard_list" => {
                                let limit = number_arg(args, "limit")?.unwrap_or(200);
                                let found = jobs::list(
                                    &state,
                                    text_arg(args, "state")?,
                                    usize::try_from(limit).unwrap_or(usize::MAX),
                                )?;
                                Ok(json!({"jobs": found}))
                            }
                            "rigyard_logs" => {
                                let id = jobs::resolve(&state, need(args, "job_id")?)?;
                                let offset = number_arg(args, "offset")?.unwrap_or(0);
                                let limit = number_arg(args, "limit")?.unwrap_or(65536);
                                let (bytes, size) = jobs::log_page(&state, id, offset, limit)?;
                                let next = offset.min(size) + bytes.len() as u64;
                                Ok(json!({
                                    "text": String::from_utf8_lossy(&bytes),
                                    "offset": offset.min(size),
                                    "next_offset": next,
                                    "size": size,
                                    "more": next < size,
                                }))
                            }
                            "rigyard_queue" => {
                                Ok(serde_json::to_value(overview(&state, 200)?)
                                    .map_err(Fail::from)?)
                            }
                            "rigyard_report" => Ok(serde_json::to_value(
                                state.journal.tally().map_err(Fail::from)?,
                            )
                            .map_err(Fail::from)?),
                            "rigyard_status" => {
                                let id = jobs::resolve(&state, need(args, "job_id")?)?;
                                Ok(serde_json::to_value(job_view(&state, id)?)
                                    .map_err(Fail::from)?)
                            }
                            "rigyard_wait" => {
                                let id = jobs::resolve(&state, need(args, "job_id")?)?;
                                let timeout = Duration::from_millis(
                                    number_arg(args, "timeout_ms")?.unwrap_or(60_000),
                                );
                                let (job, terminal) =
                                    jobs::wait(&state, id, Some(timeout), &mut *abandoned)?;
                                Ok(json!({"terminal": terminal, "job": job}))
                            }
                            "rigyard_submit" => {
                                let argv: Vec<String> = match args.get("argv") {
                                    Some(Value::Array(items)) => items
                                        .iter()
                                        .map(|v| v.as_str().map(str::to_owned))
                                        .collect::<Option<_>>()
                                        .ok_or_else(|| {
                                            ToolError::BadArgs(
                                                "argv must be a list of strings".into(),
                                            )
                                        })?,
                                    _ => {
                                        return Err(ToolError::BadArgs(
                                            "argv must be a list of strings".into(),
                                        ))
                                    }
                                };
                                if argv.is_empty() {
                                    return Err(ToolError::BadArgs(
                                        "argv must not be empty".into(),
                                    ));
                                }
                                let cwd = match text_arg(args, "cwd")? {
                                    Some(cwd) => cwd.to_owned(),
                                    None => std::env::current_dir()
                                        .map_err(Fail::from)?
                                        .display()
                                        .to_string(),
                                };
                                let spec = SubmitSpec {
                                    project: text_arg(args, "project")?.map_or_else(
                                        || {
                                            std::path::Path::new(&cwd).file_name().map_or_else(
                                                || "default".to_owned(),
                                                |n| n.to_string_lossy().into_owned(),
                                            )
                                        },
                                        str::to_owned,
                                    ),
                                    argv,
                                    cwd,
                                    client: Some(client.to_owned()),
                                    priority: jobs::parse_priority(
                                        text_arg(args, "priority")?.unwrap_or("normal"),
                                    )?,
                                    nano_cpus: jobs::parse_cpus(
                                        text_arg(args, "cpus")?.unwrap_or("1"),
                                    )?,
                                    memory_bytes: jobs::parse_size(
                                        text_arg(args, "memory")?.unwrap_or("1GiB"),
                                    )?,
                                    host: text_arg(args, "host")?.map(str::to_owned),
                                    idempotency_key: text_arg(args, "idempotency_key")?
                                        .map(str::to_owned),
                                    queue_timeout: number_arg(args, "queue_timeout")?,
                                    timeout: number_arg(args, "timeout")?.unwrap_or(86_400),
                                };
                                let (view, created) = jobs::submit(&mut state, &spec)?;
                                if created && view.state == "queued" {
                                    jobs::spawn_driver(&view.job_id, Level::Reduced)?;
                                }
                                let mut out = serde_json::to_value(&view).map_err(Fail::from)?;
                                out["created"] = json!(created);
                                Ok(out)
                            }
                            "rigyard_retry" => {
                                let id = jobs::resolve(&state, need(args, "job_id")?)?;
                                let acknowledge_unknown = match args.get("acknowledge_unknown") {
                                    None | Some(Value::Null) => false,
                                    Some(Value::Bool(b)) => *b,
                                    Some(_) => {
                                        return Err(ToolError::BadArgs(
                                            "acknowledge_unknown must be true or false".into(),
                                        ))
                                    }
                                };
                                let (view, created) =
                                    jobs::retry(&mut state, id, acknowledge_unknown)?;
                                if created && view.state == "queued" {
                                    jobs::spawn_driver(&view.job_id, Level::Reduced)?;
                                }
                                let mut out = serde_json::to_value(&view).map_err(Fail::from)?;
                                out["created"] = json!(created);
                                Ok(out)
                            }
                            "rigyard_cancel" => {
                                let id = jobs::resolve(&state, need(args, "job_id")?)?;
                                Ok(serde_json::to_value(jobs::cancel(&mut state, id)?)
                                    .map_err(Fail::from)?)
                            }
                            "rigyard_tune" => {
                                let alias = need(args, "alias")?;
                                let slots = number_arg(args, "slots")?
                                    .map(|n| {
                                        u32::try_from(n).map_err(|_| {
                                            ToolError::BadArgs("slots is too large".into())
                                        })
                                    })
                                    .transpose()?;
                                let cpus = text_arg(args, "headroom_cpus")?
                                    .map(jobs::parse_cpus)
                                    .transpose()?;
                                let memory = text_arg(args, "headroom_memory")?
                                    .map(jobs::parse_size)
                                    .transpose()?;
                                let age = number_arg(args, "max_probe_age")?;
                                let limits =
                                    jobs::tune(&mut state, alias, slots, cpus, memory, age)?;
                                Ok(
                                    json!({"alias": alias, "slots": limits.slots, "headroom_nano_cpus": limits.headroom_nano_cpus, "headroom_memory_bytes": limits.headroom_memory_bytes, "max_probe_age": limits.max_probe_age}),
                                )
                            }
                            _ => Err(ToolError::BadArgs(format!("no tool {name}"))),
                        }
                    })()
                };
                self.backlog = backlog;
                if gave_up {
                    return Ok(());
                }
                let reply = match result {
                    Ok(value) => answer(&id, tool_result(value, false, None)),
                    Err(ToolError::BadArgs(message)) => failure(&id, -32602, &message),
                    Err(ToolError::Failed(fail)) => {
                        answer(&id, tool_result(Value::Null, true, Some(fail.message)))
                    }
                };
                return writeln!(out, "{reply}");
            }
            other => failure(&id, -32601, &format!("no method {other}")),
        };
        writeln!(out, "{reply}")
    }
}

pub fn serve(allow: BTreeSet<String>) -> Res<()> {
    let (sender, lines) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let mut server = Server {
        allow,
        client: "mcp".into(),
        lines,
        backlog: VecDeque::new(),
    };
    let mut out = std::io::stdout().lock();
    loop {
        let line = match server.backlog.pop_front() {
            Some(line) => line,
            None => match server.lines.recv() {
                Ok(line) => line,
                Err(_) => return Ok(()),
            },
        };
        if line.trim().is_empty() {
            continue;
        }
        server.handle(&line, &mut out)?;
        out.flush()?;
    }
}
