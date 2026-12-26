use std::path::PathBuf;

use busfactory_core::persist::session::read_runs;
use busfactory_core::persist::session_read::{
    commit_rows, markdown, messages_hash, resumed, run_transcript,
};
use busfactory_core::SessionId;
use rmcp::model::Tool;
use rmcp::ErrorData;
use serde_json::{json, Value};

use super::{cut_text, tool, Answer};
use crate::limits::{READ_ROWS_MAX, READ_TEXT_MAX_BYTES};
use crate::read::failed;
use crate::{arguments, Server};

const NAMES: [&str; 4] = [
    "saved_session_log",
    "saved_session_replay",
    "saved_session_resume",
    "saved_session_export",
];

pub(super) fn tools() -> Vec<Tool> {
    let id = json!({ "type": "string", "maxLength": 64 });
    vec![
        tool(
            "saved_session_log",
            "The commits of a saved session, oldest first: time, intent, how many inputs changed and when (busfactory session log).",
            json!({ "id": id }),
            &["id"],
            json!({ "commits": { "type": "array", "items": { "type": "object" } }, "truncated": { "type": "boolean" } }),
            &["commits", "truncated"],
        ),
        tool(
            "saved_session_replay",
            "The hash of a saved session replayed from its messages (busfactory --json session replay).",
            json!({ "id": id }),
            &["id"],
            json!({ "hash": { "type": "string" } }),
            &["hash"],
        ),
        tool(
            "saved_session_resume",
            "Loads a saved session in memory, the way busfactory session resume does, and says how many runs it has and how many commits came after the snapshot. It continues no shift: run and message are refused as the command refuses them.",
            json!({ "id": id, "run": { "type": "string" }, "message": { "type": "string" } }),
            &["id"],
            json!({ "session": { "type": "string" }, "runs": { "type": "integer" }, "snapshot_time": { "type": "integer" }, "replayed": { "type": "integer" } }),
            &["session", "runs", "snapshot_time", "replayed"],
        ),
        tool(
            "saved_session_export",
            "The transcripts of a saved session, one entry per run, as Markdown (the default) or as the redacted JSON lines. It returns the text and writes no file; the command writes export/<run>.md.",
            json!({ "id": id, "format": { "type": "string", "enum": ["md", "jsonl"] } }),
            &["id"],
            json!({ "runs": { "type": "array", "items": { "type": "object" } }, "truncated": { "type": "boolean" } }),
            &["runs", "truncated"],
        ),
    ]
}

fn dir_of(server: &Server, id: &str) -> Result<PathBuf, String> {
    if id.parse::<SessionId>().is_err() {
        return Err(format!("session {id}: not a session id"));
    }
    let dir = server.paths.state.join("sessions").join(id);
    if dir.join("session.json").is_file() {
        Ok(dir)
    } else {
        Err(format!(
            "no saved session {id} (saved_session_list shows what exists)"
        ))
    }
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !NAMES.contains(&name) {
        return None;
    }
    Some((|| {
        let optional: &[&str] = match name {
            "saved_session_resume" => &["run", "message"],
            "saved_session_export" => &["format"],
            _ => &[],
        };
        let map = arguments(name, args, &["id"], optional)?;
        if let Some(key) = map.iter().find(|(_, v)| !v.is_string()).map(|(k, _)| k) {
            return Err(ErrorData::invalid_params(
                format!("{name}: {key} must be a string"),
                None,
            ));
        }
        let text = |key: &str| map.get(key).and_then(Value::as_str);
        let id = text("id").unwrap_or_default();
        let dir = match dir_of(server, id) {
            Ok(dir) => dir,
            Err(why) => return Ok(failed(server, &why)),
        };
        let io = |e: &dyn std::fmt::Display| {
            failed(server, &format!("saved session {id} would not read: {e}"))
        };
        match name {
            "saved_session_log" => match commit_rows(&dir) {
                Ok(rows) => {
                    let truncated = rows.len() > READ_ROWS_MAX;
                    let kept: Vec<Value> = rows.into_iter().take(READ_ROWS_MAX).collect();
                    Ok(server.data_result(
                        "the commits of a saved session",
                        json!({ "commits": kept, "truncated": truncated }),
                    ))
                }
                Err(e) => Ok(io(&e)),
            },
            "saved_session_replay" => match messages_hash(&dir) {
                Ok(hash) => Ok(server.data_result(
                    "the replay hash of a saved session",
                    json!({ "hash": hash }),
                )),
                Err(e) => Ok(io(&e)),
            },
            "saved_session_resume" => {
                if text("run").is_some() || text("message").is_some() {
                    return Ok(failed(
                        server,
                        "session resume: continuing a shift needs the interactive loop: not yet",
                    ));
                }
                match resumed(&dir, id) {
                    Ok(summary) => Ok(server.data_result("a saved session loaded", summary)),
                    Err(e) => Ok(io(&e)),
                }
            }
            _ => {
                let jsonl = text("format") == Some("jsonl");
                let mut used = 0;
                let mut truncated = false;
                let mut runs = Vec::new();
                for run in read_runs(&dir) {
                    let lines = match run_transcript(&dir, &run.id, &server.redactor) {
                        Ok(lines) => lines,
                        Err(e) => return Ok(io(&e)),
                    };
                    let mut entry = json!({ "run": run.id, "driver": run.driver });
                    if jsonl {
                        let mut kept = Vec::new();
                        for line in lines {
                            let size = line.to_string().len();
                            if used + size > READ_TEXT_MAX_BYTES || kept.len() >= READ_ROWS_MAX {
                                truncated = true;
                                break;
                            }
                            used += size;
                            kept.push(line);
                        }
                        entry["lines"] = json!(kept);
                    } else {
                        let whole = markdown(&run.id, &run.driver, &lines);
                        let room = READ_TEXT_MAX_BYTES.saturating_sub(used);
                        let (shown, cut) = if whole.len() > room {
                            let mut end = room;
                            while !whole.is_char_boundary(end) {
                                end -= 1;
                            }
                            (&whole[..end], true)
                        } else {
                            cut_text(&whole)
                        };
                        used += shown.len();
                        truncated |= cut;
                        entry["markdown"] = json!(shown);
                    }
                    runs.push(entry);
                    if truncated {
                        break;
                    }
                }
                Ok(server.data_result(
                    "the transcripts of a saved session",
                    json!({ "runs": runs, "truncated": truncated }),
                ))
            }
        }
    })())
}
