//! `logbook show`: the logbook of one topic.

use busfactory_core::continuity::{clean_topic, logbook};
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "logbook_show",
        "The continuity logbook of a topic (the newest one's when it is left out), section by section.",
        json!({ "topic": { "type": "string" } }),
        &[],
        json!({ "topic": { "type": ["string", "null"] }, "path": { "type": ["string", "null"] }, "updated": { "type": ["string", "null"] }, "sections": { "type": "object" } }),
        &["topic", "path", "sections"],
    )]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if name != "logbook_show" {
        return None;
    }
    Some(take(args, name, &["topic"]).map(|map| {
        let topic = match map.get("topic").and_then(Value::as_str).map(clean_topic).transpose() {
            Ok(t) => t,
            Err(e) => return failed(server, &e),
        };
        let layout = match super::layout(server, topic.as_deref()) {
            Ok((l, _)) => l,
            Err(e) => return failed(server, &e),
        };
        let l = match logbook::read(&layout) {
            Ok(Some(l)) => l,
            // Asking for "the newest" of nothing is an empty answer; a topic that was named is a miss.
            Ok(None) if topic.is_none() => {
                return server.data_result("no logbook yet", json!({ "topic": null, "path": null, "updated": null, "sections": {} }))
            }
            Ok(None) => return failed(server, &format!("no logbook for the topic {}", layout.topic)),
            Err(e) => return failed(server, &e.to_string()),
        };
        let sections: serde_json::Map<String, Value> = l.sections.iter().map(|(n, b)| (n.clone(), b.clone().into())).collect();
        server.data_result(
            "a continuity logbook",
            json!({ "topic": l.topic, "path": server.shorten(&layout.logbook().to_string_lossy()), "updated": l.updated, "sections": sections }),
        )
    }))
}
