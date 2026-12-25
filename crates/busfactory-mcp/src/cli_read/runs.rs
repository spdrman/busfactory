//! `runs list` and `runs inspect`: the recorded runs under `<state>/traces`. The directory is fixed,
//! a client cannot point the tool at another one.

use busfactory_trace::causal::inspector;
use busfactory_trace::view::{self, Filter, Recorded};
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{needs, take_n, tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "recorded_runs_list",
            "Every recorded run, one row each: state, counts, connections by evidence level, cost and data quality.",
            json!({}),
            &[],
            json!({ "runs": { "type": "array", "items": { "type": "object" } } }),
            &["runs"],
        ),
        tool(
            "recorded_runs_inspect",
            "One recorded run: its graph and timeline as text, or the inspector of one driver, tool use or attempt (`node`), or one recorded event (`event`).",
            json!({ "run": { "type": "string", "maxLength": 200 }, "node": { "type": "string", "maxLength": 200 }, "event": { "type": "integer", "minimum": 0 } }),
            &["run"],
            json!({ "run": { "type": "string" }, "text": { "type": "string" }, "node": { "type": "object" } }),
            &["run"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "recorded_runs_list" | "recorded_runs_inspect") {
        return None;
    }
    Some((|| {
        let map = if name == "recorded_runs_inspect" {
            take_n(args, name, &["run", "node"], &["event"])?
        } else {
            take(args, name, &[])?
        };
        let root = server.paths.state.join("traces");
        if name == "recorded_runs_list" {
            let rows = serde_json::to_value(view::fleet(&root)).unwrap_or_default();
            return Ok(server.data_result("the list of recorded runs", json!({ "runs": rows })));
        }
        let run = needs(&map, name, "run")?;
        let (id, rec) = match view::resolve(&root, run).and_then(|dir| {
            let id = dir
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            Recorded::load(&dir)
                .map(|r| (id, r))
                .map_err(|e| format!("run {run}: {e}"))
        }) {
            Ok(r) => r,
            Err(e) => return Ok(failed(server, &e)),
        };
        let mut v = json!({ "run": id });
        if let Some(node) = map.get("node").and_then(Value::as_str) {
            let Some(found) = inspector(&rec, node) else {
                return Ok(failed(
                    server,
                    &format!(
                        "run {id} has no driver, tool use or attempt {}",
                        view::clean(node, 160)
                    ),
                ));
            };
            v["node"] = serde_json::to_value(found).unwrap_or_default();
        } else if let Some(seq) = map.get("event").and_then(Value::as_u64) {
            let Some(text) = view::event(&rec, seq) else {
                return Ok(failed(server, &format!("run {id} has no event #{seq}")));
            };
            v["text"] = json!(text);
        } else {
            v["text"] = json!(view::graph(&rec, &id) + &view::timeline(&rec, &Filter::default()));
        }
        Ok(server.data_result("a recorded run", v))
    })())
}
