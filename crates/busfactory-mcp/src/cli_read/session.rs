//! `session list` and `session show`: the sessions `busfactory run` saved under the state
//! directory. They are named `saved_session_*` here because `session_list` is the tool for the live
//! terminal sessions.

use busfactory_core::persist::session::SessionMeta;
use busfactory_core::SessionId;
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{needs, tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "saved_session_list",
            "The saved sessions, newest first: id, start and end, topic, runs, outcome and cost.",
            json!({}),
            &[],
            json!({ "sessions": { "type": "array", "items": { "type": "object" } } }),
            &["sessions"],
        ),
        tool(
            "saved_session_show",
            "One saved session: its record, and its runs with status, turns and usage.",
            json!({ "id": { "type": "string" } }),
            &["id"],
            json!({ "session": { "type": "object" }, "summary": { "type": "object" }, "runs": { "type": "array", "items": { "type": "object" } } }),
            &["session", "runs"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "saved_session_list" | "saved_session_show") {
        return None;
    }
    Some((|| {
        let map = take(
            args,
            name,
            if name == "saved_session_show" {
                &["id"]
            } else {
                &[]
            },
        )?;
        let index = match super::sessions_index(server) {
            Ok(i) => i,
            Err(e) => {
                return Ok(failed(
                    server,
                    &format!("the saved sessions would not read: {e}"),
                ))
            }
        };
        if name == "saved_session_list" {
            return Ok(match index.list() {
                Ok(rows) => {
                    server.data_result("the list of saved sessions", json!({ "sessions": rows }))
                }
                Err(e) => failed(server, &e.to_string()),
            });
        }
        // Only a well-formed id gets to name a path.
        let id = needs(&map, name, "id")?;
        let dir = server.paths.state.join("sessions").join(id);
        if id.parse::<SessionId>().is_err() || !dir.join("session.json").is_file() {
            return Ok(failed(
                server,
                &format!("no saved session {id} (saved_session_list shows what exists)"),
            ));
        }
        let shown = index.show(id).ok().flatten();
        let meta = SessionMeta::read(&dir)
            .ok()
            .and_then(|m| serde_json::to_value(m).ok());
        let (Some(mut shown), Some(meta)) = (shown, meta) else {
            return Ok(failed(
                server,
                &format!("saved session {id} would not read"),
            ));
        };
        shown["summary"] = shown["session"].take();
        shown["session"] = meta;
        Ok(server.data_result("a saved session", shown))
    })())
}
