//! Recorded `Msg` streams (10 section 5): `msgs.jsonl` holds what a shift sent, one JSON object per
//! line, and replaying it through `reduce` must land on the snapshot hash that was recorded.
//!
//! Only the messages a shift task sends are recorded. Tool output and the shift summary are
//! redacted to their lengths (a replay needs no more than that); the fake provider's text and
//! the tool inputs are kept.

use std::time::Duration;

use busfactory_graph::mini::MiniGraph;
use busfactory_graph::Graph;
use busfactory_provider::{StopReason, StreamChunk, Usage};
use serde_json::{json, Value};

use crate::app::App;
use crate::ids::{JunctionId, PermissionId, ShiftId, ToolCallId};
use crate::msg::{
    Checkpoint, Decision, HookEvent, HookOutcome, Msg, NavigatorAnswer, NavigatorQuestion,
    PermissionRequest, ToolCall, ToolResult,
};
use crate::run::{ShiftError, ShiftResult};
use crate::Role;

fn chunk_json(c: &StreamChunk) -> Value {
    match c {
        StreamChunk::TextDelta(t) => json!({"k": "text", "v": t}),
        StreamChunk::ThinkingDelta(t) => json!({"k": "thinking", "v": t}),
        StreamChunk::ToolUseStart { id, name } => {
            json!({"k": "tool_start", "id": id.0.to_string(), "name": name})
        }
        StreamChunk::ToolUseInputDelta { id, json_fragment } => {
            json!({"k": "tool_input", "id": id.0.to_string(), "v": json_fragment})
        }
        StreamChunk::ToolUseEnd { id } => json!({"k": "tool_end", "id": id.0.to_string()}),
        StreamChunk::Usage(u) => json!({"k": "usage", "v": u}),
        StreamChunk::Logprob { token, logprob } => {
            json!({"k": "logprob", "token": token, "logprob": logprob})
        }
        StreamChunk::Done(r) => json!({"k": "done", "v": r}),
        StreamChunk::Waiting(t) => json!({"k": "waiting", "v": t}),
    }
}

/// One line of `msgs.jsonl`, or `None` for a message a shift task never sends.
pub fn msg_to_json(msg: &Msg) -> Option<Value> {
    Some(match msg {
        Msg::ShiftStarted {
            shift,
            driver,
            role,
            parent,
            model,
            account,
        } => json!({
            "msg": "ShiftStarted", "shift": shift.to_string(), "driver": driver.as_str(),
            "role": role.as_str(), "parent": parent.map(|p| p.to_string()),
            "model": model.0, "account": account.0,
        }),
        Msg::Stream { shift, chunks } => json!({
            "msg": "Stream", "shift": shift.to_string(),
            "chunks": chunks.iter().map(chunk_json).collect::<Vec<_>>(),
        }),
        Msg::ToolCallRequested { shift, call } => json!({
            "msg": "ToolCallRequested", "shift": shift.to_string(), "call": call.id.0.to_string(),
            "name": call.name, "input": call.input, "needs_permission": call.needs_permission,
        }),
        Msg::ToolCallFinished {
            shift,
            call_id,
            result,
            duration,
        } => json!({
            "msg": "ToolCallFinished", "shift": shift.to_string(), "call": call_id.0.to_string(),
            "content_len": result.content.len(), "is_error": result.is_error,
            "ms": duration.as_millis() as u64,
        }),
        Msg::ShiftFinished { shift, result } => {
            let mut r = serde_json::to_value(result).ok()?;
            r["summary"] = "".into();
            r["summary_len"] = result.summary.len().into();
            r["summary_file"] = Value::Null;
            json!({"msg": "ShiftFinished", "shift": shift.to_string(), "result": r})
        }
        Msg::ShiftFailed { shift, error } => {
            json!({"msg": "ShiftFailed", "shift": shift.to_string(), "error": error})
        }
        Msg::UsageUpdate { shift, usage } => {
            json!({"msg": "UsageUpdate", "shift": shift.to_string(), "usage": usage})
        }
        Msg::PermissionNeeded { request: r } => json!({
            "msg": "PermissionNeeded", "id": r.id.to_string(), "driver": r.driver.as_str(),
            "shift": r.shift.to_string(), "call": r.call.0.to_string(), "tool": r.tool,
            "summary": r.summary,
        }),
        Msg::PermissionDecided {
            id,
            decision,
            reason,
        } => json!({
            "msg": "PermissionDecided", "id": id.to_string(), "decision": decision,
            "reason": reason,
        }),
        Msg::HookFired {
            shift,
            event,
            outcome,
        } => json!({
            "msg": "HookFired", "shift": shift.map(|r| r.to_string()), "event": event,
            "exit_code": outcome.exit_code, "message": outcome.message,
        }),
        Msg::NavigatorAnswered {
            junction,
            question,
            answer,
        } => json!({
            "msg": "NavigatorAnswered", "junction": junction.0, "kind": question.kind.as_str(),
            "context": question.context, "choices": question.choices,
            "choice": answer.choice, "p": answer.p, "verdict": answer.verdict,
            "latency_ms": answer.latency.as_millis() as u64, "source": answer.source,
        }),
        Msg::InstructorSpoke {
            checkpoint,
            advice,
            tokens_read,
        } => json!({
            "msg": "InstructorSpoke", "checkpoint": checkpoint.name(), "advice": advice,
            "tokens_read": tokens_read,
        }),
        Msg::CheckpointHit { checkpoint, detail } => json!({
            "msg": "CheckpointHit", "checkpoint": checkpoint.name(), "detail": detail,
        }),
        Msg::Compacted { shift, pre_tokens } => {
            json!({"msg": "Compacted", "shift": shift.to_string(), "pre_tokens": pre_tokens})
        }
        Msg::TransferWritten { path } => {
            json!({"msg": "TransferWritten", "path": path.display().to_string()})
        }
        _ => return None,
    })
}

fn field<'a>(v: &'a Value, k: &str) -> Result<&'a Value, String> {
    v.get(k).ok_or_else(|| format!("missing {k}"))
}

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    field(v, k)?
        .as_str()
        .ok_or_else(|| format!("{k}: not a string"))
}

fn shift_id(v: &Value, k: &str) -> Result<ShiftId, String> {
    text(v, k)?.parse().map_err(|e| format!("{k}: {e}"))
}

fn call_id(v: &Value, k: &str) -> Result<ToolCallId, String> {
    text(v, k)?
        .parse()
        .map(ToolCallId)
        .map_err(|e| format!("{k}: {e}"))
}

fn from_value<T: serde::de::DeserializeOwned>(v: &Value, k: &str) -> Result<T, String> {
    serde_json::from_value(field(v, k)?.clone()).map_err(|e| format!("{k}: {e}"))
}

fn chunk_from_json(v: &Value) -> Result<StreamChunk, String> {
    Ok(match text(v, "k")? {
        "text" => StreamChunk::TextDelta(text(v, "v")?.into()),
        "thinking" => StreamChunk::ThinkingDelta(text(v, "v")?.into()),
        "tool_start" => StreamChunk::ToolUseStart {
            id: call_id(v, "id")?,
            name: text(v, "name")?.into(),
        },
        "tool_input" => StreamChunk::ToolUseInputDelta {
            id: call_id(v, "id")?,
            json_fragment: text(v, "v")?.into(),
        },
        "tool_end" => StreamChunk::ToolUseEnd {
            id: call_id(v, "id")?,
        },
        "usage" => StreamChunk::Usage(from_value::<Usage>(v, "v")?),
        "logprob" => StreamChunk::Logprob {
            token: text(v, "token")?.into(),
            logprob: field(v, "logprob")?.as_f64().ok_or("logprob")? as f32,
        },
        "done" => StreamChunk::Done(from_value::<StopReason>(v, "v")?),
        "waiting" => StreamChunk::Waiting(text(v, "v")?.into()),
        other => return Err(format!("unknown chunk kind {other}")),
    })
}

/// The inverse of `msg_to_json`; redacted fields come back as filler of the recorded length.
pub fn msg_from_json(v: &Value) -> Result<Msg, String> {
    let shift = || shift_id(v, "shift");
    Ok(match text(v, "msg")? {
        "ShiftStarted" => Msg::ShiftStarted {
            shift: shift()?,
            driver: text(v, "driver")?
                .parse()
                .map_err(|e| format!("driver: {e}"))?,
            role: Role::parse(text(v, "role")?).ok_or("role")?,
            parent: match field(v, "parent")? {
                Value::Null => None,
                _ => Some(shift_id(v, "parent")?),
            },
            model: crate::ids::ModelId(text(v, "model")?.into()),
            account: crate::ids::AccountName(text(v, "account")?.into()),
        },
        "Stream" => Msg::Stream {
            shift: shift()?,
            chunks: field(v, "chunks")?
                .as_array()
                .ok_or("chunks")?
                .iter()
                .map(chunk_from_json)
                .collect::<Result<_, _>>()?,
        },
        "ToolCallRequested" => Msg::ToolCallRequested {
            shift: shift()?,
            call: ToolCall {
                id: call_id(v, "call")?,
                name: text(v, "name")?.into(),
                input: field(v, "input")?.clone(),
                needs_permission: field(v, "needs_permission")?.as_bool().ok_or("flag")?,
            },
        },
        "ToolCallFinished" => Msg::ToolCallFinished {
            shift: shift()?,
            call_id: call_id(v, "call")?,
            result: ToolResult {
                content: "?".repeat(field(v, "content_len")?.as_u64().ok_or("len")? as usize),
                is_error: field(v, "is_error")?.as_bool().ok_or("flag")?,
                ..Default::default()
            },
            duration: Duration::from_millis(field(v, "ms")?.as_u64().ok_or("ms")?),
        },
        "ShiftFinished" => {
            let r = field(v, "result")?;
            let mut result: ShiftResult = from_value(v, "result")?;
            result.summary = "?".repeat(field(r, "summary_len")?.as_u64().ok_or("len")? as usize);
            Msg::ShiftFinished {
                shift: shift()?,
                result,
            }
        }
        "ShiftFailed" => Msg::ShiftFailed {
            shift: shift()?,
            error: from_value::<ShiftError>(v, "error")?,
        },
        "UsageUpdate" => Msg::UsageUpdate {
            shift: shift()?,
            usage: from_value(v, "usage")?,
        },
        "PermissionNeeded" => Msg::PermissionNeeded {
            request: PermissionRequest {
                id: permission_id(v)?,
                driver: text(v, "driver")?
                    .parse()
                    .map_err(|e| format!("driver: {e}"))?,
                shift: shift()?,
                call: call_id(v, "call")?,
                tool: text(v, "tool")?.into(),
                summary: text(v, "summary")?.into(),
            },
        },
        "PermissionDecided" => Msg::PermissionDecided {
            id: permission_id(v)?,
            decision: from_value::<Decision>(v, "decision")?,
            reason: from_value(v, "reason")?,
        },
        "HookFired" => Msg::HookFired {
            shift: match field(v, "shift")? {
                Value::Null => None,
                _ => Some(shift()?),
            },
            event: from_value::<HookEvent>(v, "event")?,
            outcome: HookOutcome {
                exit_code: field(v, "exit_code")?.as_i64().ok_or("exit_code")? as i32,
                message: from_value(v, "message")?,
            },
        },
        "NavigatorAnswered" => Msg::NavigatorAnswered {
            junction: JunctionId(field(v, "junction")?.as_u64().ok_or("junction")?),
            question: NavigatorQuestion {
                kind: text(v, "kind")?.into(),
                context: text(v, "context")?.into(),
                choices: from_value(v, "choices")?,
            },
            answer: NavigatorAnswer {
                choice: text(v, "choice")?.into(),
                p: field(v, "p")?.as_f64().ok_or("p")? as f32,
                verdict: from_value(v, "verdict")?,
                latency: Duration::from_millis(field(v, "latency_ms")?.as_u64().ok_or("ms")?),
                source: from_value(v, "source")?,
            },
        },
        "InstructorSpoke" => Msg::InstructorSpoke {
            checkpoint: checkpoint(v)?,
            advice: text(v, "advice")?.into(),
            tokens_read: field(v, "tokens_read")?.as_u64().ok_or("tokens_read")?,
        },
        "CheckpointHit" => Msg::CheckpointHit {
            checkpoint: checkpoint(v)?,
            detail: text(v, "detail")?.into(),
        },
        "Compacted" => Msg::Compacted {
            shift: shift()?,
            pre_tokens: field(v, "pre_tokens")?.as_u64().ok_or("pre_tokens")?,
        },
        "TransferWritten" => Msg::TransferWritten {
            path: text(v, "path")?.into(),
        },
        other => return Err(format!("cannot replay {other}")),
    })
}

fn permission_id(v: &Value) -> Result<PermissionId, String> {
    text(v, "id")?.parse().map_err(|e| format!("id: {e}"))
}

fn checkpoint(v: &Value) -> Result<Checkpoint, String> {
    Ok(match text(v, "checkpoint")? {
        "before_plan" => Checkpoint::BeforePlan,
        "same_error_x2" => Checkpoint::SameErrorX2,
        "before_done" => Checkpoint::BeforeDone,
        other => Checkpoint::Custom(other.into()),
    })
}

/// Steps every line of `msgs.jsonl` into `app`. The caller builds the app, so it picks the graph
/// backend and whether the dashboard's `view:` nodes are registered.
pub fn replay_into<G: Graph>(app: &mut App<G>, jsonl: &str) -> Result<(), String> {
    for (n, line) in jsonl.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
        let v: Value = serde_json::from_str(line).map_err(|e| format!("line {}: {e}", n + 1))?;
        let msg = msg_from_json(&v).map_err(|e| format!("line {}: {e}", n + 1))?;
        app.step(msg).map_err(|e| format!("line {}: {e}", n + 1))?;
    }
    Ok(())
}

/// FNV-1a over the snapshot's JSON: it only has to be stable, not secret.
pub fn snapshot_hash<G: Graph>(graph: &G) -> String {
    let json = serde_json::to_vec(&graph.snapshot()).expect("a snapshot serialises");
    let hash = json.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("fnv1a64:{hash:016x}")
}

/// Replays `msgs.jsonl` through `reduce` on the mini engine and returns the snapshot hash.
pub fn replay_hash(jsonl: &str) -> Result<String, String> {
    let mut app = App::new(MiniGraph::new(), || 0);
    replay_into(&mut app, jsonl)?;
    Ok(snapshot_hash(&app.graph))
}
