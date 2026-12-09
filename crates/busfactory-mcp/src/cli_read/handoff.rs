//! `handoff list` and `handoff show`: the handoff files of the continuity directory.

use std::path::PathBuf;

use busfactory_core::continuity::clean_topic;
use busfactory_core::continuity::handoff::{self, Handoff};
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "handoff_list",
            "The handoffs of one topic, or of every topic, newest first, with status, outcome, goal and what is next.",
            json!({ "topic": { "type": "string" } }),
            &[],
            json!({ "handoffs": { "type": "array", "items": { "type": "object" } } }),
            &["handoffs"],
        ),
        tool(
            "handoff_show",
            "One handoff, by default the newest. A `path` has to be a file under the handoff directory.",
            json!({ "path": { "type": "string" }, "topic": { "type": "string" } }),
            &[],
            json!({ "path": { "type": "string" }, "goal": { "type": "string" }, "now": { "type": "string" } }),
            &["path"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "handoff_list" | "handoff_show") {
        return None;
    }
    Some((|| {
        let map = take(args, name, if name == "handoff_show" { &["path", "topic"] } else { &["topic"] })?;
        let topic = match map.get("topic").and_then(Value::as_str).map(clean_topic).transpose() {
            Ok(t) => t,
            Err(e) => return Ok(failed(server, &e)),
        };
        let layout = match super::layout(server, topic.as_deref()) {
            Ok((l, _)) => l,
            Err(e) => return Ok(failed(server, &e)),
        };
        // Both look in one topic only when one is named.
        let found = handoff::list(&layout.handoffs(), topic.as_deref());
        let shorten = |p: &std::path::Path| server.shorten(&p.to_string_lossy());
        if name == "handoff_list" {
            let rows: Vec<Value> = found
                .iter()
                .map(|p| {
                    let mut row = handoff::summary(p);
                    row["path"] = json!(shorten(p));
                    row
                })
                .collect();
            return Ok(server.data_result("the list of handoffs", json!({ "handoffs": rows })));
        }
        let path: PathBuf = match map.get("path").and_then(Value::as_str) {
            // A client names a file, so it has to be one of the handoffs, not any file.
            Some(p) => match std::fs::canonicalize(p) {
                Ok(c) if found_in(&layout.handoffs(), &c) => c,
                _ => return Ok(failed(server, "path: not a handoff under the handoff directory (handoff_list shows them)")),
            },
            None => match found.into_iter().next() {
                Some(p) => p,
                None => return Ok(failed(server, "no handoff yet")),
            },
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return Ok(failed(server, &format!("{}: {e}", shorten(&path)))),
        };
        match Handoff::parse(&text) {
            Ok(h) => {
                let mut v = h.to_json();
                v["path"] = json!(shorten(&path));
                Ok(server.data_result("a handoff", v))
            }
            Err(e) => Ok(failed(server, &format!("{}: {e}", shorten(&path)))),
        }
    })())
}

/// Whether `file` (already resolved) sits under the real handoff directory.
fn found_in(root: &std::path::Path, file: &std::path::Path) -> bool {
    std::fs::canonicalize(root).is_ok_and(|r| file.starts_with(r)) && file.extension().is_some_and(|e| e == "yaml")
}
