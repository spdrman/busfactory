//! `memory recall`: the best matches for a query among the memory files, logbooks and transfers.

use busfactory_core::continuity::recall::MemoryIndex;
use busfactory_core::persist::index::Index;
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{take_n, tool, Answer};
use crate::read::failed;
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "memory_recall",
        "The best matches for a query among the memory, logbook and transfer files, best first. The index is built in memory for the call, so nothing on disk changes.",
        json!({ "query": { "type": "string", "maxLength": 1024 }, "k": { "type": "integer", "minimum": 1, "maximum": 50 } }),
        &["query"],
        json!({ "hits": { "type": "array", "items": { "type": "object" } } }),
        &["hits"],
    )]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if name != "memory_recall" {
        return None;
    }
    Some(take_n(args, name, &["query"], &["k"]).map(|map| {
        let Some(query) = map.get("query").and_then(Value::as_str) else {
            return failed(server, "memory_recall needs a query");
        };
        if query.len() > 1024 {
            return failed(server, "query: at most 1024 bytes");
        }
        let (layout, config) = match super::layout(server, None) {
            Ok(l) => l,
            Err(e) => return failed(server, &e),
        };
        let k = map
            .get("k")
            .and_then(Value::as_u64)
            .map_or(config.memory.recall_k as usize, |k| k.clamp(1, 50) as usize);
        let hits = Index::in_memory().and_then(|mut i| {
            i.sync(&layout)?;
            i.recall(&layout, query, k)
        });
        match hits {
            Ok(hits) => server.data_result(
                "the memory files that match a query",
                json!({ "hits": hits }),
            ),
            Err(e) => failed(server, &e.to_string()),
        }
    }))
}
