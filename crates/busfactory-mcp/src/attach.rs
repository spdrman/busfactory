//! The tools of an attached driver session (#322, Phase 1 spike). `busfactory_attach`, `next_stop` and
//! `stop_result` are behind `--allow attach`, `session_present` behind `--allow present`; the
//! session has to opt in as well (`--control-attach`, `--control-present`). The registry, the
//! keyboard's acceptance and the screen are the session's; this end redacts what goes down,
//! wraps what a stop carries as data, and keeps the one rule only this process can keep: while a
//! stop is in flight on its client, nothing that would start more work goes through.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use rmcp::model::{CallToolResult, Implementation, JsonObject, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::limits::SESSION_TEXT_MAX;
use crate::{arguments, schema, text, Server, DRAFT_2020_12};

/// Name and what it says it does.
const TOOLS: [(&str, &str); 11] = [
    ("busfactory_attach", "Ask to attach this driver session to the live busfactory session. The user's busfactory screen shows a code, which is not given to you: ask the user to accept it at the busfactory keyboard. Until then nothing is attached. capacity (default 1) is how many stops you can hold at once, for instance as sub-drivers; the user's config caps it."),
    ("next_stop", "Ask for the next stop busfactory queued for this session. The stop arrives as data; carry it out in your own context and answer with stop_result. You may decline."),
    ("stop_result", "Answer the stop you were given: done, declined (with a reason) or failed, and a short summary. A late result or a used token is refused."),
    ("stop_ack", "Tell busfactory you have begun the stop you pulled with next_stop. Once per stop. If the user cancelled the stop the answer says interrupt: stop work on it and do not send a result."),
    ("stop_tool_call", "Report one tool call you made for the stop you hold, by tool name only (no arguments, no output). Optional, and what you report is labelled as reported by you. If the user cancelled the stop the answer says interrupt: stop work on it."),
    ("attached_route_run", "Start a route whose stops all run on this attached session, in the live busfactory session, with no provider account. busfactory queues the stops and you pull them with next_stop, in plan order, and answer each with stop_result. It asks the user to confirm first, and needs the session to have been started with --control-attach and this session accepted. Poll with attached_journey_status."),
    ("attached_journey_status", "Where an attached journey stands: each stop's state, the stop you hold now, and the pool of attached sessions. Without journey, every journey of the live session. Read-only."),
    ("attached_journey_cancel", "Cancel an attached journey: the stops not started are dropped and a stop you hold is interrupted (you see it on your next stop_ack, stop_tool_call or next_stop). Cancel is final: a cancelled journey cannot be resumed."),
    ("attached_journey_resume", "Carry on an attached journey whose busfactory session went down, from its journal (journey_id is the journal id the status answer shows), with the stops it already finished left alone. Only a journey whose session went down continues: a completed, failed or cancelled journey is refused. reconcile says, for each stop that was in flight when the session went down, whether it took effect (applied true) or not (false, it runs again). It asks the user to confirm first."),
    ("session_present", "Show the user a message or a small table on a read-only panel of the busfactory screen. The first panel waits for the user's yes at the busfactory keyboard. It never opens a screen with live keys and never takes the focus."),
    ("route_show_in_session", "Show a route on the busfactory screen as a read-only panel: the tree by parent with fan-out lanes collapsed, the critical path, and how its work is spread over stops, drivers, models and runtimes. With journey (the handle of an attached journey, or of a scheduled execution from execution_status) it adds each stop's state. With pin true the diagram stays on the main screen through Esc and follows the journey, until the user types /route unpin (default false: Esc closes it, and over a pinned pane it opens above the pane instead of replacing it). The answer carries the same numbers as data. Same rules as session_present."),
];

const USAGE_KEYS: [&str; 3] = ["input_tokens", "output_tokens", "model"];

fn with_usage(m: &serde_json::Map<String, Value>, op: &mut Value) {
    for key in USAGE_KEYS {
        if let Some(v) = m.get(key).filter(|v| !v.is_null()) {
            op[key] = v.clone();
        }
    }
}

fn input_schema(tool: &str) -> Value {
    let string = json!({ "type": "string" });
    let count = json!({ "type": "integer", "minimum": 0 });
    let list = json!({ "type": "array", "items": string });
    let (props, required): (Value, Vec<&str>) = match tool {
        "busfactory_attach" => (
            json!({ "label": string, "lineage": list, "requires": list, "model": string, "capacity": { "type": "integer", "minimum": 1 } }),
            vec![],
        ),
        "next_stop" => (
            json!({ "wait_ms": { "type": "integer", "minimum": 0 } }),
            vec![],
        ),
        "stop_result" => (
            json!({ "token": string, "status": { "type": "string", "enum": ["done", "declined", "failed"] }, "summary": string, "input_tokens": count, "output_tokens": count, "model": string }),
            vec!["token", "status", "summary"],
        ),
        "stop_ack" => (
            json!({ "token": string, "input_tokens": count, "output_tokens": count, "model": string }),
            vec!["token"],
        ),
        "stop_tool_call" => (
            json!({ "token": string, "name": string }),
            vec!["token", "name"],
        ),
        "attached_route_run" => (
            json!({ "name": { "type": "string", "pattern": "^[a-z0-9][a-z0-9_-]{0,63}$" }, "input": string }),
            vec!["name"],
        ),
        "attached_journey_status" | "attached_journey_cancel" => (
            json!({ "journey": string }),
            if tool == "attached_journey_cancel" {
                vec!["journey"]
            } else {
                vec![]
            },
        ),
        "attached_journey_resume" => (
            json!({
                "journey_id": string,
                "reconcile": { "type": "array", "maxItems": 64, "items": {
                    "type": "object",
                    "properties": { "stop": string, "applied": { "type": "boolean" } },
                    "required": ["stop", "applied"],
                    "additionalProperties": false,
                } },
            }),
            vec!["journey_id"],
        ),
        "session_present" => (
            json!({ "title": string, "message": string, "columns": list, "rows": { "type": "array", "items": list } }),
            vec!["title"],
        ),
        "route_show_in_session" => (
            json!({ "name": string, "journey": string, "pin": { "type": "boolean" } }),
            vec!["name"],
        ),
        _ => (json!({}), vec![]),
    };
    json!({
        "$schema": DRAFT_2020_12,
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

pub(crate) fn tools() -> Vec<Tool> {
    TOOLS
        .iter()
        .map(|(name, about)| {
            let status = *name == "attached_journey_status";
            let reads = *name == "next_stop" || status;
            Tool::new(*name, *about, schema(input_schema(name)))
                .with_raw_output_schema(schema(
                    json!({ "$schema": DRAFT_2020_12, "type": "object" }),
                ))
                .with_annotations(
                    ToolAnnotations::new()
                        .read_only(status)
                        .destructive(false)
                        .idempotent(reads)
                        .open_world(false),
                )
        })
        .collect()
}

/// The strings of `key` (an array of strings), redacted.
fn list(server: &Server, v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(|s| server.redactor.redact(s).into_owned())
            .collect()
    })
}

/// How often a waiting `next_stop` asks the session again, and the longest it waits. The session
/// answers at once, so the wait is here; the poll stays well inside the socket's line limit.
const POLL: Duration = Duration::from_secs(3);
const WAIT_MAX: Duration = Duration::from_secs(20);

/// Where this client keeps the token busfactory handed it: `BUSFACTORY_CLIENT_TOKEN_FILE`, or
/// `~/.local/state/busfactory/accept/<client>.token`.
fn token_file(client: &str) -> Option<std::path::PathBuf> {
    if let Some(f) = std::env::var_os("BUSFACTORY_CLIENT_TOKEN_FILE") {
        return Some(f.into());
    }
    let safe: String = client
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let home = std::env::var_os("HOME")?;
    Some(
        std::path::Path::new(&home)
            .join(".local/state/busfactory/accept")
            .join(format!("{}.token", safe.trim_start_matches('.'))),
    )
}

/// The token the session handed `client` when the keyboard accepted it, if this process has it.
pub(crate) fn client_token(client: &str) -> Option<String> {
    let token = std::fs::read_to_string(token_file(client)?).ok()?;
    Some(token.trim().to_owned()).filter(|t| !t.is_empty())
}

/// The file 0600 in a directory 0700. Outside Unix nothing here can make a file owner-only, so it
/// is not written at all.
fn store_token(file: &std::path::Path, token: &str) -> std::io::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (file, token);
        Err(std::io::ErrorKind::Unsupported.into())
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Some(dir) = file.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(file)?;
        f.write_all(token.as_bytes())
    }
}

impl Server {
    /// `next_stop` with `wait_ms`: asks until a stop comes or the wait (at most 20 s) is spent,
    /// without holding the thread.
    pub(crate) async fn next_stop_waiting(
        &self,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
        args: Option<JsonObject>,
        wait_ms: u64,
        now: Instant,
    ) -> Result<CallToolResult, ErrorData> {
        let until = tokio::time::Instant::now() + Duration::from_millis(wait_ms).min(WAIT_MAX);
        loop {
            let answer = self.call_from(client, addr, "next_stop", args.clone(), now);
            let empty = answer.as_ref().is_ok_and(|r| {
                r.is_error != Some(true)
                    && r.structured_content
                        .as_ref()
                        .is_some_and(|b| b["stop"].is_null() && b.get("interrupt").is_none())
            });
            if !empty || tokio::time::Instant::now() + POLL > until {
                return answer;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    pub(crate) fn attach_tool(
        &self,
        name: &str,
        args: &Value,
        client: &str,
        session: &mut Option<String>,
    ) -> Result<CallToolResult, ErrorData> {
        let Some(link) = self.session.as_ref() else {
            return Err(ErrorData::invalid_params(
                format!("unknown tool {name}"),
                None,
            ));
        };
        let mut shown: Option<Value> = None;
        let request = match name {
            "busfactory_attach" => {
                let m = arguments(
                    name,
                    args,
                    &[],
                    &["label", "lineage", "requires", "model", "capacity"],
                )?;
                // How many stops this session holds at once, each run as a sub-driver; busfactory caps it.
                let capacity = match m.get("capacity") {
                    None | Some(Value::Null) => None,
                    Some(c) => match c.as_u64().filter(|n| *n >= 1) {
                        Some(n) => Some(n),
                        None => {
                            return Err(ErrorData::invalid_params(
                                "busfactory_attach: capacity is a whole number of 1 or more",
                                None,
                            ))
                        }
                    },
                };
                // The process that spawned this one is the driver session.
                #[cfg(unix)]
                let pid = Some(std::os::unix::process::parent_id());
                #[cfg(not(unix))]
                let pid: Option<u32> = None;
                json!({
                    "op": "attach",
                    "label": m.get("label").and_then(Value::as_str),
                    "lineage": list(self, m.get("lineage")),
                    "requires": list(self, m.get("requires")),
                    // What the client says it runs on: a routing label for `attach_to`, never a permission.
                    "model": m.get("model").and_then(Value::as_str).map(|s| self.redactor.redact(s).into_owned()),
                    "capacity": capacity,
                    "pid": pid,
                    "cwd": std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()),
                })
            }
            "next_stop" => {
                arguments(name, args, &[], &["wait_ms"])?;
                json!({ "op": "next_stop" })
            }
            "stop_result" => {
                let m = arguments(name, args, &["token", "status", "summary"], &USAGE_KEYS)?;
                let status = text(name, m, "status")?;
                if !["done", "declined", "failed"].contains(&status) {
                    return Err(ErrorData::invalid_params(
                        "stop_result: status is done, declined or failed",
                        None,
                    ));
                }
                let summary = text(name, m, "summary")?;
                if summary.len() > SESSION_TEXT_MAX {
                    return Ok(self.fail(format!(
                        "stop_result: the summary is over {} KiB, so nothing was sent",
                        SESSION_TEXT_MAX / 1024
                    )));
                }
                let mut op = json!({
                    "op": "stop_result",
                    "token": text(name, m, "token")?,
                    "status": status,
                    "summary": self.redactor.redact(summary),
                });
                with_usage(m, &mut op);
                op
            }
            "stop_ack" => {
                let m = arguments(name, args, &["token"], &USAGE_KEYS)?;
                let mut op = json!({ "op": "stop_ack", "token": text(name, m, "token")? });
                with_usage(m, &mut op);
                op
            }
            "stop_tool_call" => {
                let m = arguments(name, args, &["token", "name"], &[])?;
                json!({
                    "op": "stop_tool_call",
                    "token": text(name, m, "token")?,
                    "name": self.redactor.redact(text(name, m, "name")?),
                })
            }
            "attached_route_run" => {
                let expect = args.get("expect").cloned();
                let bare = crate::run::without_expect(args);
                let m = arguments(name, &bare, &["name"], &["input"])?;
                let wf = text(name, m, "name")?;
                if !busfactory_core::route::valid_name(wf) {
                    return Ok(self.fail("the name must match ^[a-z0-9][a-z0-9_-]{0,63}$"));
                }
                let input = m.get("input").map_or(Ok(""), |_| text(name, m, "input"))?;
                if input.len() > SESSION_TEXT_MAX {
                    return Ok(self.fail(format!(
                        "attached_route_run: the input is over {} KiB, so nothing was started",
                        SESSION_TEXT_MAX / 1024
                    )));
                }
                json!({ "op": "attached_route_run", "name": wf, "input": self.redactor.redact(input), "expect": expect })
            }
            "attached_journey_status" => {
                let m = arguments(name, args, &[], &["journey"])?;
                let mut request = json!({ "op": "attached_journey_status" });
                if m.contains_key("journey") {
                    request["journey"] = json!(text(name, m, "journey")?);
                }
                request
            }
            "attached_journey_cancel" => {
                let m = arguments(name, args, &["journey"], &[])?;
                json!({ "op": "attached_journey_cancel", "journey": text(name, m, "journey")? })
            }
            "attached_journey_resume" => {
                let expect = args.get("expect").cloned();
                let bare = crate::run::without_expect(args);
                let m = arguments(name, &bare, &["journey_id"], &["reconcile"])?;
                let mut reconcile = Vec::new();
                let given = match m.get("reconcile") {
                    None => &[][..],
                    Some(Value::Array(a)) => a.as_slice(),
                    Some(_) => {
                        return Err(ErrorData::invalid_params(
                            "attached_journey_resume: reconcile is a list of {stop, applied}",
                            None,
                        ))
                    }
                };
                for r in given {
                    let (Some(stop), Some(applied)) = (
                        r.get("stop").and_then(Value::as_str),
                        r.get("applied").and_then(Value::as_bool),
                    ) else {
                        return Err(ErrorData::invalid_params(
                            "attached_journey_resume: reconcile is a list of {stop, applied}",
                            None,
                        ));
                    };
                    reconcile
                        .push(json!({ "stop": self.redactor.redact(stop), "applied": applied }));
                }
                if reconcile.len() > 64 {
                    return Err(ErrorData::invalid_params(
                        "attached_journey_resume: at most 64 reconcile entries",
                        None,
                    ));
                }
                json!({ "op": "attached_journey_resume", "journey_id": text(name, m, "journey_id")?, "reconcile": reconcile, "expect": expect })
            }
            "route_show_in_session" => {
                let m = arguments(name, args, &["name"], &["journey", "pin"])?;
                let pin = match m.get("pin") {
                    None => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => {
                        return Err(ErrorData::invalid_params(
                            format!("{name}: pin must be a boolean"),
                            None,
                        ))
                    }
                };
                use busfactory_core::route::distribution::{distribution, flow, panel};
                let (view, numbers, mut diagram) = match m.get("journey").and_then(Value::as_str) {
                    None => match self.compiled(name, m)? {
                        Ok(plan) => (
                            panel(&plan, None),
                            plan["distribution"].clone(),
                            flow(&plan, None),
                        ),
                        Err(refused) => return Ok(refused),
                    },
                    Some(id) => match self
                        .runs
                        .as_ref()
                        .and_then(|runs| runs.body(id, &self.redactor))
                    {
                        None => {
                            let row = self
                                .session
                                .as_ref()
                                .and_then(|link| {
                                    link.call_quick(
                                        name,
                                        json!({ "op": "attached_journey_status", "journey": id }),
                                    )
                                    .ok()
                                })
                                .map(|answer| answer["journeys"][0].clone())
                                .filter(|row| row["journey"] == id);
                            let Some(row) = row else {
                                return Ok(self.fail("no journey with that handle (it is unknown, or from another server process)"));
                            };
                            if row["route"] != m["name"] {
                                return Ok(self.fail(format!(
                                    "journey {id} is a journey of {}, not of {}",
                                    row["route"].as_str().unwrap_or("another route"),
                                    m["name"].as_str().unwrap_or("that route")
                                )));
                            }
                            match self.compiled(name, m)? {
                                Ok(plan) => {
                                    let mut diagram = flow(&plan, None);
                                    diagram["journey"] = row["journal"].clone();
                                    diagram["state"] = row["state"].clone();
                                    (panel(&plan, None), plan["distribution"].clone(), diagram)
                                }
                                Err(refused) => return Ok(refused),
                            }
                        }
                        Some(mut body) => {
                            let Some(plan) = self.pinned_plan(&body, name) else {
                                return Ok(self.fail("that journey has no stop view: only a journey on the route scheduler does, see execution_status"));
                            };
                            if plan["route"]["name"] != m["name"] {
                                return Ok(self.fail(format!(
                                    "journey {id} is a journey of {}, not of {}",
                                    plan["route"]["name"].as_str().unwrap_or("another route"),
                                    m["name"].as_str().unwrap_or("that route")
                                )));
                            }
                            self.place_stops(name, &mut body["route_scheduler"], &plan);
                            let mut diagram = flow(&plan, Some(&body["route_scheduler"]));
                            diagram["journey"] = body["route_scheduler"]["journey_id"].clone();
                            (
                                panel(&plan, Some(&body["route_scheduler"])),
                                distribution(&plan),
                                diagram,
                            )
                        }
                    },
                };
                shown = Some(numbers);
                diagram["pin"] = pin.into();
                self.redactor.redact_json(&mut diagram);
                let cell = |v: &Value| self.redactor.redact(v.as_str().unwrap_or("")).into_owned();
                json!({
                    "op": "present",
                    "title": cell(&view["title"]),
                    "message": cell(&view["message"]),
                    "flow": diagram,
                    "columns": list(self, view.get("columns")),
                    "rows": view["rows"].as_array().map_or_else(Vec::new, |r| {
                        r.iter().map(|row| list(self, Some(row))).collect::<Vec<_>>()
                    }),
                })
            }
            "session_present" => {
                let m = arguments(name, args, &["title"], &["message", "columns", "rows"])?;
                let rows: Vec<Vec<String>> = m
                    .get("rows")
                    .and_then(Value::as_array)
                    .map_or_else(Vec::new, |r| {
                        r.iter().map(|row| list(self, Some(row))).collect()
                    });
                json!({
                    "op": "present",
                    "title": self.redactor.redact(text(name, m, "title")?),
                    "message": self.redactor.redact(m.get("message").and_then(Value::as_str).unwrap_or("")),
                    "columns": list(self, m.get("columns")),
                    "rows": rows,
                })
            }
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown tool {other}"),
                    None,
                ))
            }
        };
        let mut request = request;
        *session = link.target().ok();
        // A client that was accepted before shows the token it was handed, so the session knows it
        // from a stranger that only reuses its name. A refused resume changes nothing: it is asked.
        let resumes = matches!(
            name,
            "busfactory_attach" | "session_present" | "route_show_in_session"
        );
        let file = token_file(client);
        if let (true, Some(token)) = (
            resumes,
            file.as_deref()
                .and_then(|f| std::fs::read_to_string(f).ok()),
        ) {
            let _ = link.call(
                client,
                json!({ "op": "resume", "client_token": token.trim() }),
            );
        }
        // The claim the session gave with the first "pending" answer (#492) is kept next to the token
        // file and goes down with the next attach or panel request: it is what tells the session
        // this is the process that asked, and not another one that only reuses the name.
        let claim_file = file.as_deref().map(|f| {
            let mut p = f.as_os_str().to_owned();
            p.push(".claim");
            std::path::PathBuf::from(p)
        });
        if let (true, Some(claim)) = (
            resumes,
            claim_file
                .as_deref()
                .and_then(|f| std::fs::read_to_string(f).ok())
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty()),
        ) {
            request["claim"] = json!(claim);
        }
        let change = !matches!(
            name,
            "next_stop" | "stop_ack" | "stop_tool_call" | "attached_journey_status"
        );
        if change {
            let limited = self
                .session_limiter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(std::time::Instant::now());
            if let Err(secs) = limited {
                return Ok(self.fail(format!(
                    "rate limit: at most {} session changes a minute, try again in {secs} s",
                    crate::limits::SESSION_CHANGES_PER_MINUTE
                )));
            }
        }
        let answer = link.call(client, request);
        // A result, whether the session took it or refused it as late or used, ends the wait:
        // the stop is over either way.
        if name == "stop_result" {
            let mut held = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if held.as_ref().map(|h| h.0.as_str()) == args.get("token").and_then(Value::as_str) {
                *held = None;
            }
        }
        let mut answer = match answer {
            Ok(a) => a,
            Err(why) => return Ok(self.fail(why)),
        };
        // The token the session hands back goes to a private file, never to the driver.
        if let Some(token) = answer
            .as_object_mut()
            .and_then(|o| o.remove("client_token"))
        {
            if let (Some(f), Some(t)) = (file.as_deref(), token.as_str()) {
                if let Err(e) = store_token(f, t) {
                    return Ok(self.fail(format!(
                        "accepted, but the client token could not be stored: {e}"
                    )));
                }
            }
        }
        // The claim goes to a private file too, and is never shown to the driver.
        if let Some(claim) = answer.as_object_mut().and_then(|o| o.remove("claim")) {
            if let (Some(f), Some(c)) = (claim_file.as_deref(), claim.as_str()) {
                if let Err(e) = store_token(f, c) {
                    return Ok(self.fail(format!("asked, but the claim could not be stored: {e}")));
                }
            }
        }
        // An interrupt ends the wait: the stop is over, and a late result would be refused.
        if answer["interrupt"].as_bool() == Some(true) {
            let mut held = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if held.as_ref().map(|h| h.0.as_str()) == args.get("token").and_then(Value::as_str) {
                *held = None;
            }
        }
        match name {
            "next_stop" => {
                let mut answer = answer;
                if let Some(stop) = answer.get_mut("stop").filter(|s| !s.is_null()) {
                    let token = stop["token"].as_str().unwrap_or_default().to_owned();
                    let prompt = stop["prompt"].as_str().unwrap_or_default().to_owned();
                    let what = "a stop busfactory asks this session to carry out, from the busfactory session the user attached it to";
                    stop["prompt"] = json!(self.as_data(what, &prompt, None));
                    stop["how_to_answer"] = json!(format!(
                        "carry it out here, then call stop_result with token {token}; you may decline"
                    ));
                    let secs = stop["deadline_secs"].as_u64().unwrap_or(0);
                    *self.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                        token,
                        std::time::Instant::now() + std::time::Duration::from_secs(secs),
                    ));
                }
                Ok(self.done(answer))
            }
            "route_show_in_session" => {
                let mut answer = answer;
                answer["distribution"] = shown.unwrap_or(Value::Null);
                Ok(self.done(answer))
            }
            _ => Ok(self.done(answer)),
        }
    }
}
